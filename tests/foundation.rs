mod support;

use support::{authority, grant};

use std::{
    cell::Cell,
    future::{pending, ready},
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use laravel::{Application, config::Env, event::Event};
use stero_tenancy::{
    BoundRegistry, InvalidTenantId, LookupError, ScopeError, TenantId, TenantRegistry,
    current_tenant,
    events::{
        EndingTenancy, InitializingTenancy, RevertedToCentralContext, RevertingToCentralContext,
        TenancyEnded, TenancyInitialized,
    },
    lookup_tenant, require_central, require_tenant, run_central, run_tenant, within_central,
    within_tenant,
};

fn tenant(value: &str) -> TenantId {
    value.parse().unwrap()
}

#[test]
fn tenant_id_preserves_valid_identifiers_and_rejects_invalid_ones() {
    let id = tenant("School-A.01");
    assert_eq!(id.as_str(), "School-A.01");
    assert_eq!(id, tenant("School-A.01"));
    assert_ne!(id, tenant("school-a.01"));

    for invalid in ["", " ", " a", "a ", "a\0b", "a\nb", "a\u{a0}"] {
        assert_eq!(invalid.parse::<TenantId>(), Err(InvalidTenantId));
    }
}

#[tokio::test]
async fn missing_or_conflicting_scope_fails_closed() {
    let issuer = authority(&["a", "b"]);
    let a = tenant("a");
    let b = tenant("b");
    assert_eq!(require_central(), Err(ScopeError::Missing));
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    assert_eq!(require_tenant(&a), Err(ScopeError::Missing));

    run_central(issuer.grant_central().unwrap(), async {
        assert_eq!(require_tenant(&a), Err(ScopeError::Conflict));
        assert_eq!(current_tenant(), Err(ScopeError::Conflict));
    })
    .await
    .unwrap();

    run_tenant(grant(&issuer, &a), async {
        assert_eq!(require_central(), Err(ScopeError::Conflict));
        assert_eq!(require_tenant(&b), Err(ScopeError::Conflict));
        assert_eq!(
            run_central(issuer.grant_central().unwrap(), async { unreachable!() }).await,
            Err(ScopeError::Conflict)
        );
        assert_eq!(
            run_tenant(grant(&issuer, &b), async { unreachable!() }).await,
            Err(ScopeError::Conflict)
        );
        require_tenant(&a).unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn feat_19_helpers_require_the_matching_active_scope() {
    let issuer = authority(&["a", "b"]);
    let foreign = authority(&["a"]);
    let verifier = issuer.verifier();
    let a = tenant("a");
    let b = tenant("b");
    let owner = verifier.snapshot_tenant(&a).unwrap();
    let denied = async || panic!("scope rejection must precede polling");

    assert_eq!(
        within_central(&verifier, denied()).await,
        Err(ScopeError::Missing)
    );
    assert_eq!(
        within_tenant(&owner, denied()).await,
        Err(ScopeError::Missing)
    );
    run_central(issuer.grant_central().unwrap(), async {
        assert_eq!(
            within_central(&verifier, async {
                tokio::task::yield_now().await;
                require_central().unwrap();
                "central"
            })
            .await,
            Ok("central")
        );
        assert_eq!(
            within_tenant(&owner, denied()).await,
            Err(ScopeError::Conflict)
        );
    })
    .await
    .unwrap();
    run_central(foreign.grant_central().unwrap(), async {
        assert_eq!(
            within_central(&verifier, denied()).await,
            Err(ScopeError::Conflict)
        );
    })
    .await
    .unwrap();
    run_tenant(grant(&issuer, &a), async {
        assert_eq!(
            within_tenant(&owner, async {
                tokio::task::yield_now().await;
                current_tenant().unwrap()
            })
            .await,
            Ok(a.clone())
        );
        assert_eq!(
            within_central(&verifier, denied()).await,
            Err(ScopeError::Conflict)
        );
    })
    .await
    .unwrap();
    run_tenant(grant(&issuer, &b), async {
        assert_eq!(
            within_tenant(&owner, denied()).await,
            Err(ScopeError::Conflict)
        );
    })
    .await
    .unwrap();
    run_tenant(grant(&foreign, &a), async {
        assert_eq!(
            within_tenant(&owner, denied()).await,
            Err(ScopeError::Conflict)
        );
    })
    .await
    .unwrap();
    issuer.rotate_tenant(&a).unwrap();
    run_tenant(grant(&issuer, &a), async {
        assert_eq!(
            within_tenant(&owner, denied()).await,
            Err(ScopeError::Stale)
        );
    })
    .await
    .unwrap();
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
}

#[tokio::test]
async fn feat_19_pending_helper_cannot_resume_in_another_scope() {
    let issuer = authority(&["a", "b"]);
    let a = tenant("a");
    let b = tenant("b");
    let verifier = issuer.verifier();
    let owner = verifier.snapshot_tenant(&a).unwrap();
    let mut central = pin!(within_central(&verifier, async {
        tokio::task::yield_now().await;
        unreachable!("central work may not resume under a new grant");
    }));
    run_central(issuer.grant_central().unwrap(), async {
        tokio::select! {
            biased;
            _ = central.as_mut() => unreachable!(),
            _ = ready(()) => {}
        }
    })
    .await
    .unwrap();
    assert_eq!(
        run_central(issuer.grant_central().unwrap(), central).await,
        Ok(Err(ScopeError::Conflict))
    );

    let mut tenant = pin!(within_tenant(&owner, async {
        tokio::task::yield_now().await;
        unreachable!("tenant A work may not resume under tenant B");
    }));
    run_tenant(grant(&issuer, &a), async {
        tokio::select! {
            biased;
            _ = tenant.as_mut() => unreachable!(),
            _ = ready(()) => {}
        }
    })
    .await
    .unwrap();
    assert_eq!(
        run_tenant(grant(&issuer, &b), tenant).await,
        Ok(Err(ScopeError::Conflict))
    );
}

struct Registry {
    calls: Arc<AtomicUsize>,
    result: Result<Option<TenantId>, &'static str>,
}

impl Registry {
    fn new(result: Result<Option<TenantId>, &'static str>) -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            result,
        }
    }
}

impl TenantRegistry for Registry {
    type Error = &'static str;

    async fn find(&self, _id: &TenantId) -> Result<Option<TenantId>, Self::Error> {
        struct CheckCentralOnDrop;

        impl Drop for CheckCentralOnDrop {
            fn drop(&mut self) {
                // Normal completion runs inside the admitted poll. Dropping
                // a suspended lookup runs without tenancy authority.
                assert!(matches!(
                    require_central(),
                    Ok(()) | Err(ScopeError::Missing)
                ));
            }
        }

        require_central().unwrap();
        let _check_drop = CheckCentralOnDrop;
        self.calls.fetch_add(1, Ordering::Relaxed);
        tokio::task::yield_now().await;
        require_central().unwrap();
        self.result.clone()
    }
}

#[tokio::test]
async fn lookup_requires_central_scope_and_preserves_lookup_outcomes() {
    let issuer = authority(&["a", "b"]);
    let verifier = issuer.verifier();
    let a = tenant("a");
    let raw = Registry::new(Ok(Some(a.clone())));
    let calls = raw.calls.clone();
    let registry = BoundRegistry::new(&verifier, raw);
    assert_eq!(
        lookup_tenant(&registry, &a).await,
        Err(LookupError::Scope(ScopeError::Missing))
    );
    assert_eq!(
        run_tenant(grant(&issuer, &a), lookup_tenant(&registry, &a))
            .await
            .unwrap(),
        Err(LookupError::Scope(ScopeError::Conflict))
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let foreign = authority(&["a"]);
    run_central(foreign.grant_central().unwrap(), async {
        assert_eq!(
            lookup_tenant(&registry, &a).await,
            Err(LookupError::Scope(ScopeError::Conflict))
        );
    })
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    run_central(issuer.grant_central().unwrap(), async {
        assert_eq!(lookup_tenant(&registry, &a).await, Ok(Some(a.clone())));
        let unknown = BoundRegistry::new(&verifier, Registry::new(Ok(None)));
        assert_eq!(lookup_tenant(&unknown, &a).await, Ok(None));
        let unavailable = BoundRegistry::new(&verifier, Registry::new(Err("unavailable")));
        assert_eq!(
            lookup_tenant(&unavailable, &a).await,
            Err(LookupError::Backend("unavailable"))
        );
        let mismatched = BoundRegistry::new(&verifier, Registry::new(Ok(Some(tenant("b")))));
        assert_eq!(
            lookup_tenant(&mismatched, &a).await,
            Err(LookupError::MismatchedTenant)
        );
    })
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn concurrent_siblings_keep_their_own_identity() {
    let issuer = authority(&["a", "b"]);
    let a = tenant("a");
    let b = tenant("b");
    run_central(issuer.grant_central().unwrap(), async {
        let a_started = Cell::new(false);
        let b_started = Cell::new(false);
        let (first, second, _) = tokio::join!(
            run_tenant(grant(&issuer, &a), async {
                require_tenant(&a).unwrap();
                a_started.set(true);
                tokio::task::yield_now().await;
                assert!(b_started.get());
                assert_eq!(current_tenant(), Ok(a.clone()));
                assert_eq!(require_tenant(&b), Err(ScopeError::Conflict));
            }),
            run_tenant(grant(&issuer, &b), async {
                require_tenant(&b).unwrap();
                b_started.set(true);
                tokio::task::yield_now().await;
                assert!(a_started.get());
                assert_eq!(current_tenant(), Ok(b.clone()));
                assert_eq!(require_tenant(&a), Err(ScopeError::Conflict));
            }),
            async { require_central().unwrap() },
        );
        first.unwrap();
        second.unwrap();
        require_central().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nesting_restores_the_enclosing_scope_after_success_and_error() {
    let issuer = authority(&["a", "b"]);
    let a = tenant("a");
    run_central(issuer.grant_central().unwrap(), async {
        run_central(issuer.grant_central().unwrap(), async {
            require_central().unwrap()
        })
        .await
        .unwrap();
        require_central().unwrap();
        let result = run_tenant(grant(&issuer, &a), async {
            assert_eq!(
                run_tenant(grant(&issuer, &a), async { current_tenant().unwrap() }).await,
                Ok(a.clone())
            );
            require_tenant(&a).unwrap();
            Err::<(), _>("operation failed")
        })
        .await;
        assert_eq!(result, Ok(Err("operation failed")));
        require_central().unwrap();
    })
    .await
    .unwrap();
    assert_eq!(require_central(), Err(ScopeError::Missing));
}

#[tokio::test]
async fn cancellation_masks_tenancy_during_drop_and_restores_the_parent() {
    let issuer = authority(&["a", "b"]);
    struct RecordDrop<'a>(&'a Cell<Option<Result<TenantId, ScopeError>>>);

    impl Drop for RecordDrop<'_> {
        fn drop(&mut self) {
            self.0.set(Some(current_tenant()));
        }
    }

    let a = tenant("a");
    let dropped_in = Cell::new(None);
    run_central(issuer.grant_central().unwrap(), async {
        tokio::select! {
            biased;
            _ = run_tenant(grant(&issuer, &a), async {
                let _record = RecordDrop(&dropped_in);
                pending::<()>().await;
            }) => unreachable!(),
            _ = ready(()) => {},
        }
        assert_eq!(dropped_in.take(), Some(Err(ScopeError::Missing)));
        require_central().unwrap();
    })
    .await
    .unwrap();
    assert_eq!(require_central(), Err(ScopeError::Missing));
}

#[tokio::test]
async fn direct_execution_notifies_once_per_grant_without_inventing_a_central_parent()
-> laravel::Result<()> {
    let issuer = authority(&["a"]);
    let id = tenant("a");
    let owner = issuer.verifier().snapshot_tenant(&id)?;
    let log = Arc::new(Mutex::new(Vec::new()));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let log = log.clone();
            move |events, _| {
                macro_rules! record {
                    ($event:ty, $name:literal) => {{
                        let log = log.clone();
                        events.listen(move |event: Event<$event>| {
                            let log = log.clone();
                            async move {
                                assert_eq!(event.tenant.as_str(), "a");
                                log.lock().unwrap().push(($name, current_tenant()));
                                Ok(())
                            }
                        });
                    }};
                }
                record!(InitializingTenancy, "initializing");
                record!(TenancyInitialized, "initialized");
                record!(EndingTenancy, "ending");
                record!(RevertingToCentralContext, "reverting");
                record!(RevertedToCentralContext, "reverted");
                record!(TenancyEnded, "ended");
            }
        })
        .create();
    app.scope(async || {
        run_tenant(grant(&issuer, &id), async {
            within_tenant(&owner, async {
                run_tenant(grant(&issuer, &id), async {
                    log.lock().unwrap().push(("handler", current_tenant()));
                })
                .await
            })
            .await??;
            Ok::<_, ScopeError>(())
        })
        .await??;
        let tenant = Ok(id.clone());
        assert_eq!(
            *log.lock().unwrap(),
            [
                ("initializing", tenant.clone()),
                ("initialized", tenant.clone()),
                ("initializing", tenant.clone()),
                ("initialized", tenant.clone()),
                ("handler", tenant.clone()),
                ("ending", tenant.clone()),
                ("ended", tenant.clone()),
                ("ending", tenant),
                ("ended", Err(ScopeError::Missing)),
            ]
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_pending_tenant_operation_cannot_resume_under_a_conflicting_tenant() {
    let issuer = authority(&["a", "b"]);
    let mut operation = pin!(run_tenant(grant(&issuer, &tenant("a")), async {
        tokio::task::yield_now().await;
        unreachable!("the operation must not resume under a different tenant");
    }));
    tokio::select! {
        biased;
        _ = operation.as_mut() => unreachable!(),
        _ = ready(()) => {},
    }
    assert_eq!(
        run_tenant(grant(&issuer, &tenant("b")), operation).await,
        Ok(Err(ScopeError::Conflict))
    );
}

#[tokio::test]
async fn a_pending_registry_lookup_cannot_resume_outside_central_scope() {
    let issuer = authority(&["a", "b"]);
    let verifier = issuer.verifier();
    let a = tenant("a");
    let raw = Registry::new(Ok(Some(a.clone())));
    let calls = raw.calls.clone();
    let registry = BoundRegistry::new(&verifier, raw);
    let mut lookup = pin!(lookup_tenant(&registry, &a));
    run_central(issuer.grant_central().unwrap(), async {
        tokio::select! {
            biased;
            _ = lookup.as_mut() => unreachable!(),
            _ = ready(()) => {},
        }
    })
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(lookup.await, Err(LookupError::Scope(ScopeError::Missing)));
}

#[tokio::test]
async fn spawned_tasks_start_unscoped_and_can_enter_an_explicit_scope() {
    let issuer = authority(&["a", "b"]);
    let a = tenant("a");
    run_central(issuer.grant_central().unwrap(), async {
        assert_eq!(
            tokio::spawn(async { require_central() }).await.unwrap(),
            Err(ScopeError::Missing)
        );
        run_tenant(grant(&issuer, &a), async {
            let child_id = a.clone();
            let child_issuer = issuer.clone();
            let child = tokio::spawn(async move {
                assert_eq!(current_tenant(), Err(ScopeError::Missing));
                assert_eq!(require_central(), Err(ScopeError::Missing));
                run_tenant(grant(&child_issuer, &child_id), async {
                    current_tenant().unwrap()
                })
                .await
                .unwrap()
            });
            assert_eq!(child.await.unwrap(), a);
            require_tenant(&a).unwrap();
        })
        .await
        .unwrap();
        require_central().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn reentry_timeout_and_panic_restore_the_exact_enclosing_authority() {
    use std::{
        future::{Future, poll_fn},
        panic::{AssertUnwindSafe, catch_unwind},
        task::Poll,
        time::Duration,
    };
    let issuer = authority(&["a", "b"]);
    let a = tenant("a");
    let b = tenant("b");
    run_central(issuer.grant_central().unwrap(), async {
        run_tenant(grant(&issuer, &a), async {
            let owner = issuer.verifier().snapshot_tenant(&a).unwrap();
            assert_eq!(
                run_tenant(grant(&issuer, &a), async { current_tenant() })
                    .await
                    .unwrap(),
                Ok(a.clone())
            );
            assert_eq!(
                run_tenant(grant(&issuer, &b), async { panic!("must not enter B") }).await,
                Err(ScopeError::Conflict)
            );
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(5),
                    run_tenant(grant(&issuer, &a), pending::<()>())
                )
                .await
                .is_err()
            );
            owner.require_current().unwrap();
            let mut nested = Box::pin(run_tenant(grant(&issuer, &a), async {
                tokio::task::yield_now().await;
                panic!("synthetic unwind");
            }));
            poll_fn(
                |cx| match catch_unwind(AssertUnwindSafe(|| nested.as_mut().poll(cx))) {
                    Err(_) => Poll::Ready(()),
                    Ok(Poll::Pending) => Poll::Pending,
                    Ok(Poll::Ready(_)) => panic!("expected unwind"),
                },
            )
            .await;
            drop(nested);
            owner.require_current().unwrap();
            assert_eq!(current_tenant(), Ok(a.clone()));
        })
        .await
        .unwrap();
        issuer.verifier().require_central().unwrap();
        run_tenant(grant(&issuer, &b), async { require_tenant(&b).unwrap() })
            .await
            .unwrap();
        issuer.verifier().require_central().unwrap();
    })
    .await
    .unwrap();
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
}

#[tokio::test]
async fn laravel_sibling_memos_and_trace_tags_are_bound_to_their_own_identity() {
    use laravel::{Application, config::Env};
    let app = Application::configure()
        .replace_env(Env::default())
        .create();
    let issuer = authority(&["a", "b"]);
    let barrier = tokio::sync::Barrier::new(2);
    app.scope(async || {
        let branch = async |id: TenantId| {
            run_tenant(grant(&issuer, &id), async {
                let marker = current_tenant().unwrap().canonical_bytes();
                let trace = issuer.audit_tag(&current_tenant().unwrap());
                barrier.wait().await;
                let memo = laravel::once_for(marker, |key| async move { key }).await;
                tokio::task::yield_now().await;
                assert_eq!(memo, id.canonical_bytes());
                assert_eq!(trace, issuer.audit_tag(&id));
                assert_eq!(
                    laravel::task::spawn(async { current_tenant() })
                        .await
                        .unwrap(),
                    Err(ScopeError::Missing)
                );
                assert_eq!(
                    tokio::task::spawn_blocking(current_tenant).await.unwrap(),
                    Err(ScopeError::Missing)
                );
                assert_eq!(current_tenant().unwrap(), id);
                (trace, memo)
            })
            .await
            .unwrap()
        };
        let (a, b) = tokio::join!(branch(tenant("a")), branch(tenant("b")));
        assert_ne!(a.0, b.0);
        assert_ne!(a.1, b.1);
        assert_eq!(current_tenant(), Err(ScopeError::Missing));
    })
    .await;
}
