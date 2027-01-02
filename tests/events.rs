use std::{
    io,
    sync::{Arc, Mutex},
};

use laravel::{Application, config::Env, container::Inject, event::Event};
use stero_tenancy::{
    TenantId,
    events::{DomainCreated, DomainDeleted, DomainUpdated, TenantCreated},
    persistent_registry::DomainOwner,
};

#[tokio::test]
async fn database_events_use_typed_laravel_listeners_without_a_driver() -> laravel::Result<()> {
    use stero_tenancy::events::{CreatingDatabase, DatabaseCreated, DatabaseTarget};
    let log = Arc::new(Mutex::new(Vec::new()));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let log = log.clone();
            move |events, _| {
                let first = log.clone();
                events.listen(move |event: Event<CreatingDatabase>| {
                    let first = first.clone();
                    async move {
                        first
                            .lock()
                            .unwrap()
                            .push((false, event.tenant.clone(), event.target));
                    }
                });
                events.listen(move |event: Event<DatabaseCreated>| {
                    let log = log.clone();
                    async move {
                        log.lock()
                            .unwrap()
                            .push((true, event.tenant.clone(), event.target));
                    }
                });
            }
        })
        .create();
    let tenant: TenantId = "event-school".parse()?;
    let target = DatabaseTarget::Allocation { version: 7 };
    app.scope(async || {
        CreatingDatabase {
            tenant: tenant.clone(),
            target,
        }
        .dispatch()
        .await?;
        DatabaseCreated {
            tenant: tenant.clone(),
            target,
        }
        .dispatch()
        .await
    })
    .await?;
    assert_eq!(
        *log.lock().unwrap(),
        [(false, tenant.clone(), target), (true, tenant, target)]
    );
    Ok(())
}

#[cfg(feature = "sqlite")]
#[path = "support/registry_creation_events.rs"]
mod registry_creation_events;

#[cfg(feature = "sqlite")]
mod registry_mutation_events {
    use super::registry_creation_events::{native_sqlite_registry, standalone_sqlite_registry};
    use super::*;
    use laravel::db::Connection;
    use stero_tenancy::{
        Authority,
        events::{
            CreatingDomain, DeletingDomain, DeletingTenant, DomainSaved, RetiringTenant,
            RotatingTenant, SavingDomain, SavingTenant, TenantDeleted, TenantRetired,
            TenantRotated, TenantSaved, TenantUpdated, UpdatingDomain, UpdatingTenant,
        },
        persistent_registry::{
            CentralRegistry, Mutation, RegistryError, Stage, TenantMetadata, TenantMutation,
        },
        run_central,
    };

    type Delivery = (&'static str, TenantId, i64, i64);
    type Observed = Arc<Mutex<Vec<(Stage, Mutation)>>>;

    struct RecordEvents {
        probe: Connection,
        revision_query: &'static str,
        deliveries: Mutex<Vec<Delivery>>,
        failing: Mutex<Option<&'static str>>,
    }

    impl RecordEvents {
        async fn record(
            &self,
            name: &'static str,
            tenant: &TenantId,
            revision: i64,
        ) -> laravel::Result<()> {
            let persisted = self
                .probe
                .query(self.revision_query)
                .scalar::<i64>()
                .await?
                .unwrap();
            self.deliveries
                .lock()
                .unwrap()
                .push((name, tenant.clone(), revision, persisted));
            if *self.failing.lock().unwrap() == Some(name) {
                return Err(io::Error::other(name).into());
            }
            Ok(())
        }

        fn assert_deliveries(&self, tenant: &TenantId, expected: &[(&str, i64, i64)]) {
            assert_eq!(
                std::mem::take(&mut *self.deliveries.lock().unwrap()),
                expected
                    .iter()
                    .map(|&(name, revision, persisted)| (name, tenant.clone(), revision, persisted))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[tokio::test]
    async fn standalone_sqlite_mutation_events() -> laravel::Result<()> {
        let (_dir, issuer, registry, probe) = standalone_sqlite_registry().await?;
        exercise(&issuer, registry, probe, true, |registry, log| {
            registry.with_observer(move |stage, event| {
                log.lock().unwrap().push((stage, event.clone()));
            })
        })
        .await
    }

    #[tokio::test]
    async fn native_sqlite_mutation_events() -> laravel::Result<()> {
        let (_dir, issuer, registry, probe) = native_sqlite_registry().await?;
        exercise(&issuer, registry, probe, false, |registry, log| {
            registry.with_observer(move |stage, event| {
                log.lock().unwrap().push((stage, event.clone()));
            })
        })
        .await
    }

    #[tokio::test]
    async fn retention_review_retry_returns_only_the_matching_tombstone() -> laravel::Result<()> {
        let (_dir, issuer, registry, _probe) = native_sqlite_registry().await?;
        run_central(issuer.grant_central()?, async {
            let created = registry
                .create(&"retention-review".parse()?, &TenantMetadata::default())
                .await?;
            let active = registry.rotate(created.revision()).await?;
            let retired = registry.retire_for_review(active.revision()).await?;
            assert!(!retired.is_active());
            assert_eq!(
                registry.retire_for_review(active.revision()).await?,
                retired
            );
            assert!(
                registry
                    .retire_for_review(created.revision())
                    .await
                    .is_err()
            );
            Ok::<_, laravel::Error>(())
        })
        .await??;
        Ok(())
    }

    async fn exercise<R: CentralRegistry>(
        issuer: &Authority,
        registry: R,
        probe: Connection,
        standalone_sqlite: bool,
        observe: impl FnOnce(R, Observed) -> R,
    ) -> laravel::Result<()> {
        let metadata = TenantMetadata::default();
        let changed = TenantMetadata::new(serde_json::json!({"name": "Updated"}))?;
        let tenant = "synthetic-tenant".parse()?;
        let initial =
            run_central(issuer.grant_central()?, registry.create(&tenant, &metadata)).await??;
        // Each scenario has at most one active tenant. In the first scenario,
        // read its tombstone after retirement.
        let (revision_query, reject_commit_query) = if standalone_sqlite {
            (
                "SELECT revision FROM tenancy_registry ORDER BY active DESC LIMIT 1",
                "CREATE TRIGGER reject_commit AFTER UPDATE OF primary_domain ON tenancy_registry
                 BEGIN INSERT INTO commit_test VALUES (1); END",
            )
        } else {
            (
                "SELECT revision FROM tenancy_identities ORDER BY active DESC LIMIT 1",
                "CREATE TRIGGER reject_commit AFTER DELETE ON tenancy_host_ownership
                 BEGIN INSERT INTO commit_test VALUES (1); END",
            )
        };
        let recorded = Arc::new(RecordEvents {
            probe: probe.clone(),
            revision_query,
            deliveries: Mutex::default(),
            failing: Mutex::default(),
        });
        let app = Application::configure()
            .replace_env(Env::default())
            .with_events({
                let recorded = recorded.clone();
                move |events, _| {
                    macro_rules! record {
                        ($method:ident, $event:ty, $name:literal) => {{
                            let log = recorded.clone();
                            events.$method(move |event: Event<$event>| {
                                let log = log.clone();
                                async move { log.record($name, &event.tenant, event.revision).await }
                            });
                        }};
                    }
                    record!(listen, SavingTenant, "saving");
                    record!(listen, UpdatingTenant, "updating");
                    record!(listen_at_dispatch, TenantUpdated, "updated");
                    record!(listen, TenantSaved, "saved");
                    record!(listen, RotatingTenant, "rotating");
                    record!(listen_at_dispatch, TenantRotated, "rotated");
                    record!(listen, RetiringTenant, "retiring");
                    record!(listen_at_dispatch, TenantRetired, "retired");
                    record!(listen, DeletingTenant, "deleting");
                    record!(listen_at_dispatch, TenantDeleted, "deleted");
                }
            })
            .create();

        app.scope(async || {
            assert!(registry.rotate(initial.revision()).await.is_err());
            recorded.assert_deliveries(&tenant, &[]);
            run_central(issuer.grant_central()?, async {
                *recorded.failing.lock().unwrap() = Some("updating");
                let error = registry
                    .replace_metadata(initial.revision(), &changed)
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), "updating");
                recorded.assert_deliveries(&tenant, &[("saving", 2, 1), ("updating", 2, 1)]);
                assert_eq!(registry.get(&tenant).await?.unwrap().metadata(), &metadata);

                *recorded.failing.lock().unwrap() = Some("updated");
                let updated = registry
                    .replace_metadata(initial.revision(), &changed)
                    .await?;
                recorded.assert_deliveries(
                    &tenant,
                    &[
                        ("saving", 2, 1),
                        ("updating", 2, 1),
                        ("updated", 2, 2),
                        ("saved", 2, 2),
                    ],
                );
                assert_eq!(registry.get(&tenant).await?.unwrap().metadata(), &changed);

                for error in [
                    registry
                        .replace_metadata(initial.revision(), &changed)
                        .await
                        .unwrap_err(),
                    registry.rotate(initial.revision()).await.unwrap_err(),
                    registry.retire(initial.revision()).await.unwrap_err(),
                ] {
                    assert_eq!(error.downcast_ref(), Some(&RegistryError::StaleRevision));
                }
                recorded.assert_deliveries(&tenant, &[]);

                *recorded.failing.lock().unwrap() = Some("rotating");
                let error = registry.rotate(updated.revision()).await.unwrap_err();
                assert_eq!(error.to_string(), "rotating");
                recorded.assert_deliveries(&tenant, &[("rotating", 3, 2)]);
                registry.verify_current(updated.revision()).await?;

                *recorded.failing.lock().unwrap() = Some("rotated");
                let rotated = registry.rotate(updated.revision()).await?;
                recorded.assert_deliveries(&tenant, &[("rotating", 3, 2), ("rotated", 3, 3)]);
                registry.verify_current(rotated.revision()).await?;

                let host = "tenant.example.test";
                let assigned = registry
                    .replace_domains(rotated.revision(), &[host])
                    .await?;
                recorded.assert_deliveries(&tenant, &[]);

                *recorded.failing.lock().unwrap() = Some("retiring");
                let error = registry.retire(assigned.revision()).await.unwrap_err();
                assert_eq!(error.to_string(), "retiring");
                recorded.assert_deliveries(&tenant, &[("retiring", 5, 4)]);
                assert_eq!(registry.domains(assigned.revision()).await?, [host]);

                *recorded.failing.lock().unwrap() = Some("deleting");
                let error = registry.retire(assigned.revision()).await.unwrap_err();
                assert_eq!(error.to_string(), "deleting");
                recorded.assert_deliveries(&tenant, &[("retiring", 5, 4), ("deleting", 5, 4)]);
                registry.verify_current(assigned.revision()).await?;
                assert_eq!(registry.domains(assigned.revision()).await?, [host]);

                *recorded.failing.lock().unwrap() = Some("retired");
                let retired = registry.retire(assigned.revision()).await?;
                recorded.assert_deliveries(
                    &tenant,
                    &[
                        ("retiring", 5, 4),
                        ("deleting", 5, 4),
                        ("retired", 5, 5),
                        ("deleted", 5, 5),
                    ],
                );
                let persisted = registry.get(&tenant).await?.unwrap();
                assert_eq!(persisted.revision(), retired.revision());
                assert!(!persisted.is_active());
                assert!(registry.resolve_domain(host).await?.is_none());
                let error = registry.rotate(retired.revision()).await.unwrap_err();
                assert_eq!(error.downcast_ref(), Some(&RegistryError::StaleRevision));
                recorded.assert_deliveries(&tenant, &[]);
                Ok::<_, laravel::Error>(())
            })
            .await?
        })
        .await?;

        *recorded.failing.lock().unwrap() = None;
        let rollback_tenant = "rollback-tenant".parse()?;
        let observed = Observed::default();
        let registry = observe(registry, observed.clone());
        let current = run_central(issuer.grant_central()?, async {
            let initial = registry.create(&rollback_tenant, &metadata).await?;
            let assigned = registry
                .replace_domains(initial.revision(), &["rollback.example.test"])
                .await?;
            observed.lock().unwrap().clear();
            registry.rotate(assigned.revision()).await
        })
        .await??;
        recorded.assert_deliveries(&rollback_tenant, &[]);
        let rotation = Mutation::Tenant {
            tenant: rollback_tenant.clone(),
            revision: 3,
            kind: TenantMutation::Rotated,
        };
        assert!(
            std::mem::take(&mut *observed.lock().unwrap())
                == [
                    (Stage::Before, rotation.clone()),
                    (Stage::Committed, rotation)
                ]
        );

        // A deferred constraint fails COMMIT after retirement clears the domain.
        reject_commit(&probe, reject_commit_query).await?;
        app.scope(async || {
            run_central(issuer.grant_central()?, async {
                let error = registry.retire(current.revision()).await.unwrap_err();
                assert!(
                    format!("{error:?}").contains("FOREIGN KEY constraint failed"),
                    "{error:?}"
                );
                Ok::<_, laravel::Error>(())
            })
            .await?
        })
        .await?;
        recorded.assert_deliveries(&rollback_tenant, &[("retiring", 4, 3), ("deleting", 4, 3)]);
        assert_eq!(
            probe.query(recorded.revision_query).scalar::<i64>().await?,
            Some(3)
        );
        let observations = std::mem::take(&mut *observed.lock().unwrap());
        assert_eq!(observations.len(), 2);
        assert!(
            observations[0]
                == (
                    Stage::Before,
                    Mutation::Tenant {
                        tenant: rollback_tenant,
                        revision: 4,
                        kind: TenantMutation::Retired,
                    }
                )
        );
        assert!(matches!(
            &observations[1],
            (Stage::Before, Mutation::Domain { .. })
        ));
        Ok(())
    }

    async fn reject_commit(probe: &Connection, trigger: &'static str) -> laravel::Result<()> {
        probe
            .query("CREATE TABLE required_for_commit (id INTEGER PRIMARY KEY)")
            .statement()
            .await?;
        probe
            .query(
                "CREATE TABLE commit_test (id INTEGER REFERENCES required_for_commit(id)
             DEFERRABLE INITIALLY DEFERRED)",
            )
            .statement()
            .await?;
        probe.query(trigger).statement().await?;
        Ok(())
    }

    type DomainDelivery = (
        &'static str,
        String,
        Option<DomainOwner>,
        Option<DomainOwner>,
    );

    #[derive(Default)]
    struct DomainEvents {
        deliveries: Mutex<Vec<DomainDelivery>>,
        failing: Mutex<Option<&'static str>>,
    }

    impl DomainEvents {
        fn assert_deliveries(&self, expected: impl IntoIterator<Item = DomainDelivery>) {
            let owner = |owner: DomainOwner| (owner.tenant, owner.primary);
            let payload = |(event, name, before, after): DomainDelivery| {
                (event, name, before.map(owner), after.map(owner))
            };
            assert_eq!(
                std::mem::take(&mut *self.deliveries.lock().unwrap())
                    .into_iter()
                    .map(payload)
                    .collect::<Vec<_>>(),
                expected.into_iter().map(payload).collect::<Vec<_>>()
            );
        }
    }

    #[tokio::test]
    async fn standalone_sqlite_domain_events() -> laravel::Result<()> {
        let (_dir, issuer, registry, probe) = standalone_sqlite_registry().await?;
        exercise_domains(
            &issuer,
            registry,
            &probe,
            "CREATE TRIGGER reject_commit AFTER UPDATE OF primary_domain ON tenancy_registry
             BEGIN INSERT INTO commit_test VALUES (1); END",
            |registry, log| {
                registry.with_observer(move |stage, event| {
                    log.lock().unwrap().push((stage, event.clone()));
                })
            },
        )
        .await
    }

    #[tokio::test]
    async fn native_sqlite_domain_events() -> laravel::Result<()> {
        let (_dir, issuer, registry, probe) = native_sqlite_registry().await?;
        exercise_domains(
            &issuer,
            registry,
            &probe,
            "CREATE TRIGGER reject_commit AFTER INSERT ON tenancy_host_ownership
             BEGIN INSERT INTO commit_test VALUES (1); END",
            |registry, log| {
                registry.with_observer(move |stage, event| {
                    log.lock().unwrap().push((stage, event.clone()));
                })
            },
        )
        .await
    }

    async fn exercise_domains<R: CentralRegistry>(
        issuer: &Authority,
        registry: R,
        probe: &Connection,
        trigger: &'static str,
        observe: impl FnOnce(R, Observed) -> R,
    ) -> laravel::Result<()> {
        let recorded = Arc::new(DomainEvents::default());
        let app = Application::configure()
            .replace_env(Env::default())
            .with_events({
                let recorded = recorded.clone();
                move |events, _| {
                    macro_rules! record {
                        ($event:ty, $name:literal) => {{
                            let log = recorded.clone();
                            events.listen_at_dispatch(move |event: Event<$event>| {
                                let log = log.clone();
                                async move {
                                    log.deliveries.lock().unwrap().push((
                                        $name,
                                        event.name.clone(),
                                        event.before.clone(),
                                        event.after.clone(),
                                    ));
                                    if *log.failing.lock().unwrap() == Some($name) {
                                        return Err(io::Error::other($name).into());
                                    }
                                    Ok(())
                                }
                            });
                        }};
                    }
                    record!(SavingDomain, "saving");
                    record!(CreatingDomain, "creating");
                    record!(DomainCreated, "created");
                    record!(DomainSaved, "saved");
                    record!(UpdatingDomain, "updating");
                    record!(DomainUpdated, "updated");
                    record!(DeletingDomain, "deleting");
                    record!(DomainDeleted, "deleted");
                }
            })
            .create();
        let source = "source".parse::<TenantId>()?;
        let target = "target".parse::<TenantId>()?;
        let (host, alias, existing) = ("a.example.test", "b.example.test", "c.example.test");
        let owner = |tenant: &TenantId, primary| {
            Some(DomainOwner {
                tenant: tenant.clone(),
                primary,
            })
        };
        let source_primary = owner(&source, true);
        let source_alias = owner(&source, false);
        let target_primary = owner(&target, true);
        let target_alias = owner(&target, false);
        let delivery =
            |event, name: &str, before: &Option<DomainOwner>, after: &Option<DomainOwner>| {
                (event, name.to_owned(), before.clone(), after.clone())
            };

        let (left, right) = app
            .scope(async || {
                run_central(issuer.grant_central()?, async {
                    let left = registry.create(&source, &TenantMetadata::default()).await?;
                    let right = registry.create(&target, &TenantMetadata::default()).await?;
                    let left = registry
                        .replace_domains(left.revision(), &["A.Example.TEST"])
                        .await?;
                    recorded.assert_deliveries(
                        ["saving", "creating", "created", "saved"]
                            .map(|event| delivery(event, host, &None, &source_primary)),
                    );
                    let unchanged = registry.replace_domains(left.revision(), &[host]).await?;
                    recorded.assert_deliveries([]);
                    let error = registry
                        .replace_domains(left.revision(), &[])
                        .await
                        .unwrap_err();
                    assert_eq!(error.downcast_ref(), Some(&RegistryError::StaleRevision));
                    recorded.assert_deliveries([]);

                    let removed = registry.replace_domains(unchanged.revision(), &[]).await?;
                    recorded.assert_deliveries(
                        ["deleting", "deleted"]
                            .map(|event| delivery(event, host, &source_primary, &None)),
                    );
                    assert!(registry.resolve_domain(host).await?.is_none());
                    Ok::<_, laravel::Error>((removed, right))
                })
                .await?
            })
            .await?;

        let observed = Observed::default();
        let registry = observe(registry, observed.clone());
        // Seed both owners outside the application scope.
        let (left, right) = run_central(issuer.grant_central()?, async {
            let left = registry
                .replace_domains(left.revision(), &[host, alias])
                .await?;
            let right = registry
                .replace_domains(right.revision(), &[existing])
                .await?;
            Ok::<_, laravel::Error>((left, right))
        })
        .await??;
        recorded.assert_deliveries([]);
        assert_eq!(observed.lock().unwrap().len(), 6);
        observed.lock().unwrap().clear();

        app.scope(async || {
            run_central(issuer.grant_central()?, async {
                let transfer = |event| delivery(event, host, &source_primary, &target_alias);
                let promotion = |event| delivery(event, alias, &source_alias, &source_primary);
                *recorded.failing.lock().unwrap() = Some("updating");
                let error = registry
                    .transfer_domain(host, left.revision(), right.revision())
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), "updating");
                recorded.assert_deliveries([transfer("saving"), transfer("updating")]);
                // These reads also verify neither revision advanced.
                assert_eq!(registry.domains(left.revision()).await?, [host, alias]);
                assert_eq!(registry.domains(right.revision()).await?, [existing]);

                *recorded.failing.lock().unwrap() = Some("updated");
                let (left, updated) = registry
                    .transfer_domain("A.Example.TEST", left.revision(), right.revision())
                    .await?;
                recorded.assert_deliveries([
                    transfer("saving"),
                    transfer("updating"),
                    promotion("saving"),
                    promotion("updating"),
                    transfer("updated"),
                    transfer("saved"),
                    promotion("updated"),
                    promotion("saved"),
                ]);
                assert_eq!(registry.domains(left.revision()).await?, [alias]);
                assert_eq!(
                    registry.domains(updated.revision()).await?,
                    [existing, host]
                );
                assert_eq!(
                    registry.resolve_domain(host).await?.unwrap().tenant_id(),
                    &target
                );
                let moved = Mutation::Domain {
                    name: host.into(),
                    before: source_primary.clone(),
                    after: target_alias.clone(),
                };
                let promoted = Mutation::Domain {
                    name: alias.into(),
                    before: source_alias.clone(),
                    after: source_primary.clone(),
                };
                assert!(
                    std::mem::take(&mut *observed.lock().unwrap())
                        == [
                            (Stage::Before, moved.clone()),
                            (Stage::Before, promoted.clone()),
                            (Stage::Committed, moved),
                            (Stage::Committed, promoted),
                        ]
                );

                *recorded.failing.lock().unwrap() = None;
                registry.retire(updated.revision()).await?;
                recorded.assert_deliveries([
                    delivery("deleting", host, &target_alias, &None),
                    delivery("deleting", existing, &target_primary, &None),
                    delivery("deleted", host, &target_alias, &None),
                    delivery("deleted", existing, &target_primary, &None),
                ]);
                assert!(registry.resolve_domain(host).await?.is_none());
                assert!(registry.resolve_domain(existing).await?.is_none());

                reject_commit(probe, trigger).await?;
                let error = registry
                    .replace_domains(left.revision(), &[alias, host])
                    .await
                    .unwrap_err();
                assert!(
                    format!("{error:?}").contains("FOREIGN KEY constraint failed"),
                    "{error:?}"
                );
                recorded.assert_deliveries(
                    ["saving", "creating"].map(|event| delivery(event, host, &None, &source_alias)),
                );
                assert_eq!(
                    probe
                        .query("SELECT COUNT(*) FROM commit_test")
                        .scalar::<i64>()
                        .await?,
                    Some(0),
                );
                Ok::<_, laravel::Error>(())
            })
            .await?
        })
        .await
    }
}

#[tokio::test]
async fn tenant_created_delivers_the_payload_to_both_listeners_in_order() {
    let received = Arc::new(Mutex::new(Vec::new()));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let received = Arc::clone(&received);
            move |events, _| {
                let first = Arc::clone(&received);
                events.listen(move |event: Event<TenantCreated>| {
                    let first = Arc::clone(&first);
                    async move {
                        first
                            .lock()
                            .unwrap()
                            .push(("first", event.tenant.clone(), event.revision));
                    }
                });
                events.listen(move |event: Event<TenantCreated>| {
                    let received = Arc::clone(&received);
                    async move {
                        received.lock().unwrap().push((
                            "second",
                            event.tenant.clone(),
                            event.revision,
                        ));
                    }
                });
            }
        })
        .create();
    let tenant = TenantId::from_key(&42_u64).unwrap();

    app.scope(async || {
        let event = TenantCreated {
            tenant: tenant.clone(),
            revision: 7,
        };
        event.dispatch().await
    })
    .await
    .unwrap();

    assert_eq!(
        *received.lock().unwrap(),
        [("first", tenant.clone(), 7), ("second", tenant, 7)]
    );
}

#[tokio::test]
async fn tenant_created_propagates_listener_errors_and_stops_dispatch() {
    async fn fail(_: Event<TenantCreated>) -> laravel::Result<()> {
        Err(io::Error::other("synthetic listener failure").into())
    }

    async fn unexpected(_: Event<TenantCreated>) {
        panic!("dispatch must stop after a listener fails");
    }

    let app = Application::configure()
        .replace_env(Env::default())
        .with_events(|events, _| {
            events.listen(fail);
            events.listen(unexpected);
        })
        .create();

    let error = app
        .scope(async || {
            let event = TenantCreated {
                tenant: "synthetic-school".parse().unwrap(),
                revision: 1,
            };
            event.dispatch().await
        })
        .await
        .unwrap_err();

    let source = error.downcast_ref::<io::Error>().unwrap();
    assert_eq!(source.to_string(), "synthetic listener failure");
}

#[tokio::test]
async fn domain_listeners_receive_ownership_and_primary_status_on_both_sides() -> laravel::Result<()>
{
    type Changes = Mutex<Vec<(String, Option<DomainOwner>, Option<DomainOwner>)>>;

    let received = Arc::new(Changes::default());
    let app = Application::configure()
        .replace_env(Env::default())
        .with_services({
            let received = Arc::clone(&received);
            move |services| {
                services.instance_as(Arc::clone(&received));
            }
        })
        .with_events(|events, _| {
            events.listen(
                async |event: Event<DomainCreated>, changes: Inject<Changes>| {
                    changes.lock().unwrap().push((
                        event.name.clone(),
                        event.before.clone(),
                        event.after.clone(),
                    ));
                },
            );
            events.listen(
                async |event: Event<DomainUpdated>, changes: Inject<Changes>| {
                    changes.lock().unwrap().push((
                        event.name.clone(),
                        event.before.clone(),
                        event.after.clone(),
                    ));
                },
            );
            events.listen(
                async |event: Event<DomainDeleted>, changes: Inject<Changes>| {
                    changes.lock().unwrap().push((
                        event.name.clone(),
                        event.before.clone(),
                        event.after.clone(),
                    ));
                },
            );
        })
        .create();

    let name = "school.example.test".to_owned();
    let secondary = DomainOwner {
        tenant: TenantId::from_key(&42_u64)?,
        primary: false,
    };
    let primary = DomainOwner {
        tenant: secondary.tenant.clone(),
        primary: true,
    };
    let transferred = DomainOwner {
        tenant: "other-school".parse()?,
        primary: false,
    };

    app.scope(async || {
        DomainCreated {
            name: name.clone(),
            before: None,
            after: Some(secondary.clone()),
        }
        .dispatch()
        .await?;
        DomainUpdated {
            name: name.clone(),
            before: Some(secondary.clone()),
            after: Some(primary.clone()),
        }
        .dispatch()
        .await?;
        DomainUpdated {
            name: name.clone(),
            before: Some(primary.clone()),
            after: Some(transferred.clone()),
        }
        .dispatch()
        .await?;
        DomainDeleted {
            name: name.clone(),
            before: Some(transferred.clone()),
            after: None,
        }
        .dispatch()
        .await
    })
    .await?;

    let received = received.lock().unwrap();
    let expected = [
        (None, Some(secondary.clone())),
        (Some(secondary), Some(primary.clone())),
        (Some(primary), Some(transferred.clone())),
        (Some(transferred), None),
    ];
    assert_eq!(received.len(), expected.len());
    for ((received_name, before, after), (expected_before, expected_after)) in
        received.iter().zip(expected)
    {
        assert_eq!(*received_name, name);
        assert!(*before == expected_before);
        assert!(*after == expected_after);
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn execution_and_before_events_dispatch_immediately_and_after_events_wait_for_commit()
-> laravel::Result<()> {
    use laravel::{
        config::database::{ConnectionConfig, Database, SqliteOptions},
        db, event,
    };
    use stero_tenancy::{
        Authority,
        events::{
            BootstrappingTenancy, CreatingDomain, CreatingTenant, InitializingTenancy,
            TenancyBootstrapped, TenancyInitialized,
        },
        lifecycle::Pipeline,
    };
    let tenant: TenantId = "synthetic-school".parse()?;
    let issuer = Authority::new();
    issuer.activate(&tenant)?;
    let pipeline = Pipeline::new(issuer.verifier(), vec![])?;

    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(|config, _| {
            let mut database = Database {
                default: "sqlite".into(),
                ..Database::default()
            };
            database.add_connection("sqlite", ConnectionConfig::sqlite(SqliteOptions::new()));
            config.set(database);
        })
        .create();

    app.scope(async || {
        for commit in [false, true] {
            let events = event::fake();
            let result = db::transaction(async |_| {
                CreatingTenant {
                    tenant: tenant.clone(),
                    revision: 1,
                }
                .dispatch()
                .await?;
                TenantCreated {
                    tenant: tenant.clone(),
                    revision: 1,
                }
                .dispatch()
                .await?;

                let owner = DomainOwner {
                    tenant: tenant.clone(),
                    primary: true,
                };
                let name = "school.example.test".to_owned();
                CreatingDomain {
                    name: name.clone(),
                    before: None,
                    after: Some(owner.clone()),
                }
                .dispatch()
                .await?;
                DomainCreated {
                    name,
                    before: None,
                    after: Some(owner),
                }
                .dispatch()
                .await?;

                events.assert_dispatched_times::<CreatingTenant>(1);
                events.assert_dispatched_times::<CreatingDomain>(1);
                events.assert_not_dispatched::<TenantCreated>();
                events.assert_not_dispatched::<DomainCreated>();
                let grant = issuer.grant_tenant(issuer.verifier().snapshot_tenant(&tenant)?)?;
                pipeline
                    .run(grant, async {
                        events.assert_dispatched_times::<InitializingTenancy>(1);
                        events.assert_dispatched_times::<TenancyInitialized>(1);
                        events.assert_dispatched_times::<BootstrappingTenancy>(1);
                        events.assert_dispatched_times::<TenancyBootstrapped>(1);
                        Ok(())
                    })
                    .await?;
                if commit {
                    Ok(())
                } else {
                    Err(io::Error::other("synthetic rollback").into())
                }
            })
            .await;

            if commit {
                result?;
                events.assert_dispatched_times::<TenantCreated>(1);
                events.assert_dispatched_times::<DomainCreated>(1);
            } else {
                assert_eq!(result.unwrap_err().to_string(), "synthetic rollback");
                events.assert_not_dispatched::<TenantCreated>();
                events.assert_not_dispatched::<DomainCreated>();
            }
            events.assert_dispatched_times::<TenancyBootstrapped>(1);
        }
        Ok(())
    })
    .await
}
