use super::*;
use stero_tenancy::persistent_registry::{
    RegistryRevision,
    sync::{Change::*, Fields, GlobalId, Mutation, Schema},
};
const SCHEMA: Schema = Schema {
    create: &["name", "origin"],
    update: &["name"],
};
fn field(key: &str, value: &str) -> Fields {
    [(key.into(), value.into())].into()
}

#[tokio::test]
async fn notifications_follow_commit_and_skip_denial_replay_and_echo() -> laravel::Result<()> {
    use laravel::{Application, config::Env, event::Event};
    use std::sync::{Arc, Mutex};
    use stero_tenancy::events::{
        CentralResourceAttachedToTenant, SyncedResourceSaved, SyncedResourceSavedInForeignDatabase,
    };
    let dir = tempfile::tempdir()?;
    let issuer = Authority::new();
    let (r, a, _) = setup(&dir.path().join("registry"), &issuer).await;
    let a = a.revision();
    let key = GlobalId::new("profile", 42)?;
    let facts = Arc::new(Mutex::new(Vec::new()));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let local = facts.clone();
            let foreign = facts.clone();
            let attached = facts.clone();
            move |events, _| {
                events.listen(move |event: Event<SyncedResourceSaved>| {
                    let local = local.clone();
                    async move {
                        local.lock().unwrap().push((
                            event.action,
                            event.version,
                            event.source.clone(),
                        ));
                        Err::<(), laravel::Error>(
                            std::io::Error::other("synthetic listener error").into(),
                        )
                    }
                });
                events.listen(move |event: Event<SyncedResourceSavedInForeignDatabase>| {
                    let foreign = foreign.clone();
                    async move {
                        foreign.lock().unwrap().push((
                            "ack",
                            event.version,
                            Some(event.tenant.clone()),
                        ));
                    }
                });
                events.listen(move |event: Event<CentralResourceAttachedToTenant>| {
                    let attached = attached.clone();
                    async move {
                        attached.lock().unwrap().push((
                            "attached",
                            event.version,
                            Some(event.tenant.clone()),
                        ));
                        Err::<(), laravel::Error>(
                            std::io::Error::other("synthetic attach listener error").into(),
                        )
                    }
                });
            }
        })
        .create();
    app.scope(async || {
        run_central(issuer.grant_central()?, async {
            r.install_sync().await?;
            let create = || command(key, 0, None, Create(field("name", "A")));
            assert!(r.propagate(&SCHEMA, create(), |_| false).await.is_err());
            r.propagate(&SCHEMA, create(), |_| true).await?;
            assert!(r.propagate(&SCHEMA, create(), |_| true).await.is_err());
            r.propagate(&SCHEMA, command(key, 1, None, Attach(a, 7)), |_| true)
                .await?;
            r.acknowledge_sync(key, a, 2).await?;
            assert!(r.acknowledge_sync(key, a, 2).await.is_err());
            r.propagate(
                &SCHEMA,
                command(key, 2, Some(a), Update(field("name", "B"))),
                |_| true,
            )
            .await?;
            assert!(r.pending_sync(key, a, 3).await?.is_none());
            Ok::<_, laravel::Error>(())
        })
        .await?
    })
    .await?;
    assert_eq!(
        *facts.lock().unwrap(),
        vec![
            ("create", 1, None),
            ("attach", 2, None),
            ("attached", 2, Some(a.tenant_id().clone())),
            ("ack", 2, Some(a.tenant_id().clone())),
            ("update", 3, Some(a.tenant_id().clone())),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn lifecycle_notifications_confirm_committed_mutations_and_deletions() -> laravel::Result<()>
{
    use laravel::{
        Application,
        config::Env,
        config::database::{ConnectionConfig, Database, SqliteOptions},
        db::DatabaseManager,
        event,
    };
    use stero_tenancy::events::{
        CentralResourceAttachedToTenant, CentralResourceDetachedFromTenant, SyncMasterDeleted,
        SyncMasterRestored, SyncedResourceDeleted, SyncedResourceSaved,
        SyncedResourceSavedInForeignDatabase,
    };

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("registry");
    let issuer = Authority::new();
    let (r, a, b) = setup(&path, &issuer).await;
    let (a, b) = (a.revision(), b.revision());
    let key = GlobalId::new("profile", 42)?;
    let probe = DatabaseManager::new(&Database::default(), ".").connect(
        ConnectionConfig::sqlite(SqliteOptions::new().filename(path).create_if_missing(false)),
    )?;
    let app = Application::configure()
        .replace_env(Env::default())
        .create();
    app.scope(async || {
        let events = event::fake();
        run_central(issuer.grant_central()?, async {
            r.install_sync().await?;
            for (version, change) in [
                (0, Create(field("name", "initial"))),
                (1, Attach(a, 7)),
                (2, Attach(b, 8)),
                (3, Detach(b)),
            ] {
                r.propagate(&SCHEMA, command(key, version, None, change), |_| true).await?;
            }
            events.assert_not_dispatched::<SyncedResourceDeleted>();
            assert!(r.propagate(&SCHEMA, command(key, 4, None, Delete), |_| false).await.is_err());
            probe.query("CREATE TABLE required_for_commit (id INTEGER PRIMARY KEY)").statement().await?;
            probe.query("CREATE TABLE commit_test (id INTEGER REFERENCES required_for_commit(id) DEFERRABLE INITIALLY DEFERRED)").statement().await?;
            probe.query("CREATE TRIGGER reject_commit AFTER INSERT ON tenancy_sync_events
                         BEGIN INSERT INTO commit_test VALUES (1); END").statement().await?;
            let error = r.propagate(&SCHEMA, command(key, 4, None, Delete), |_| true).await.unwrap_err();
            assert!(format!("{error:?}").contains("FOREIGN KEY constraint failed"));
            events.assert_not_dispatched::<SyncMasterDeleted>();
            events.assert_not_dispatched::<SyncedResourceDeleted>();
            events.assert_dispatched_times::<SyncedResourceSaved>(4);
            probe.query("DROP TRIGGER reject_commit").statement().await?;

            r.propagate(&SCHEMA, command(key, 4, None, Delete), |_| true).await?;
            assert!(r.propagate(&SCHEMA, command(key, 4, None, Delete), |_| true).await.is_err());
            assert!(r.acknowledge_sync(key, b, 5).await.is_err());
            r.acknowledge_sync(key, b, 4).await?;
            r.acknowledge_sync(key, a, 5).await?;
            assert!(r.acknowledge_sync(key, a, 5).await.is_err());
            r.propagate(&SCHEMA, command(key, 5, None, Restore), |_| true).await?;
            r.acknowledge_sync(key, a, 6).await?;
            r.rotate(b).await?;
            assert!(r.propagate(&SCHEMA, command(key, 6, None, Attach(b, 8)), |_| true).await.is_err());

            r.propagate(&SCHEMA, command(key, 6, Some(a), Delete), |_| true).await?;
            assert!(r.pending_sync(key, a, 7).await?.is_none());
            assert!(r.acknowledge_sync(key, a, 7).await.is_err());
            r.propagate(&SCHEMA, command(key, 7, None, ForceDelete), |_| true).await?;
            r.acknowledge_sync(key, a, 8).await?;
            assert!(r.acknowledge_sync(key, a, 8).await.is_err());
            assert!(r.propagate(&SCHEMA, command(key, 8, None, Restore), |_| true).await.is_err());
            Ok::<_, laravel::Error>(())
        }).await??;

        let resource = |kind, id| (kind, id) == (key.kind(), key.value());
        events.assert_dispatched_times::<CentralResourceAttachedToTenant>(2);
        for (tenant, version) in [(a, 2), (b, 3)] {
            events.assert_dispatched_where::<CentralResourceAttachedToTenant>(|event| {
                resource(event.kind, event.global_id) && event.version == version
                    && &event.tenant == tenant.tenant_id() && event.revision == tenant.number()
            });
        }
        events.assert_dispatched_times::<CentralResourceDetachedFromTenant>(1)
            .assert_dispatched_where::<CentralResourceDetachedFromTenant>(|event| {
                resource(event.kind, event.global_id) && event.version == 4
                    && &event.tenant == b.tenant_id() && event.revision == b.number()
            });
        events.assert_dispatched_times::<SyncMasterDeleted>(3);
        for (version, force) in [(5, false), (7, false), (8, true)] {
            events.assert_dispatched_where::<SyncMasterDeleted>(|event| {
                resource(event.kind, event.global_id) && event.version == version && event.force == force
            });
        }
        events.assert_dispatched_times::<SyncMasterRestored>(1)
            .assert_dispatched_where::<SyncMasterRestored>(|event| {
                resource(event.kind, event.global_id) && event.version == 6
            });
        events.assert_dispatched_times::<SyncedResourceDeleted>(6);
        for (version, tenant, force) in [
            (5, None, false),
            (4, Some(b), true),
            (5, Some(a), false),
            (7, Some(a), false),
            (8, None, true),
            (8, Some(a), true),
        ] {
            events.assert_dispatched_where::<SyncedResourceDeleted>(|event| {
                resource(event.kind, event.global_id) && event.version == version && event.force == force
                    && event.tenant.as_ref() == tenant.map(RegistryRevision::tenant_id)
                    && event.revision == tenant.map(RegistryRevision::number)
            });
        }
        events.assert_dispatched_times::<SyncedResourceSaved>(8);
        events.assert_dispatched_times::<SyncedResourceSavedInForeignDatabase>(4);
        Ok(())
    }).await
}
fn command<'a>(
    key: GlobalId,
    expected: i64,
    source: Option<&'a RegistryRevision>,
    change: stero_tenancy::persistent_registry::sync::Change<'a>,
) -> Mutation<'a> {
    Mutation {
        key,
        expected,
        source,
        change,
    }
}
macro_rules! scenario{
    ($name:ident,$r:ident,$key:ident,$a:ident,$b:ident,$body:block)=>{
        #[tokio::test]
        async fn $name()->laravel::Result<()>{
            let dir=tempfile::tempdir()?;
            let issuer=Authority::new();
            let ($r,first,second)=setup(&dir.path().join("registry"),&issuer).await;
            let ($a,$b)=(first.revision(),second.revision());
            let $key=GlobalId::new("profile",42)?;
            run_central(issuer.grant_central()?,async {
                $r.install_sync().await?;
                $r.propagate(&SCHEMA,command($key,0,None,Create(field("origin","initial"))),|_|true).await?;
                $r.propagate(&SCHEMA,command($key,1,None,Attach($a,17)),|_|true).await?;
                $body
                Ok(())
            }).await?
        }
    }
}
scenario!(feat_01_only_mapped, r, key, a, b, {
    assert!(r.pending_sync(key, b, 2).await.is_err());
    assert!(
        r.propagate(&SCHEMA, command(key, 2, None, Attach(b, 17)), |_| false)
            .await
            .is_err()
    );
    assert!(
        r.propagate(&SCHEMA, command(key, 2, None, Attach(a, 17)), |_| true)
            .await
            .is_err()
    );
    assert_eq!(r.pending_sync(key, a, 2).await?.unwrap().local_id, 17);
    r.acknowledge_sync(key, a, 2).await?;
    assert!(r.pending_sync(key, a, 2).await?.is_none());
});
scenario!(feat_02_both_directions, r, key, a, b, {
    r.propagate(&SCHEMA, command(key, 2, None, Attach(b, 17)), |_| true)
        .await?;
    r.acknowledge_sync(key, a, 3).await?;
    r.propagate(
        &SCHEMA,
        command(key, 3, Some(a), Update(field("name", "new"))),
        |_| true,
    )
    .await?;
    assert!(r.pending_sync(key, a, 4).await?.is_none());
    assert!(r.pending_sync(key, b, 3).await.is_err());
    assert_eq!(
        r.pending_sync(key, b, 4).await?.unwrap().fields["name"],
        "new"
    );
    assert!(
        r.propagate(
            &SCHEMA,
            command(key, 3, Some(a), Update(field("name", "old"))),
            |_| true
        )
        .await
        .is_err()
    );
});
scenario!(feat_03_distinct_fields, r, key, a, _b, {
    for name in ["origin", "tenant_id", "password"] {
        assert!(
            r.propagate(
                &SCHEMA,
                command(key, 2, None, Update(field(name, "bad"))),
                |_| true
            )
            .await
            .is_err()
        );
    }
    r.propagate(
        &SCHEMA,
        command(key, 2, None, Update(field("name", "allowed"))),
        |_| true,
    )
    .await?;
    assert_eq!(
        r.pending_sync(key, a, 3).await?.unwrap().fields["origin"],
        "initial"
    );
});
scenario!(feat_04_pivot_recovery, r, key, a, b, {
    r.propagate(&SCHEMA, command(key, 2, Some(b), Attach(b, 12)), |_| true)
        .await?;
    assert!(
        r.propagate(&SCHEMA, command(key, 3, Some(b), Detach(a)), |_| true)
            .await
            .is_err()
    );
    r.propagate(&SCHEMA, command(key, 3, None, Detach(a)), |_| true)
        .await?;
    r.acknowledge_sync(key, b, 4).await?;
    r.propagate(
        &SCHEMA,
        command(key, 4, Some(b), Update(field("name", "after detach"))),
        |_| true,
    )
    .await?;
    for requested in [4, 5] {
        let e = r.pending_sync(key, a, requested).await?.unwrap();
        assert_eq!(e.version, 4);
        assert_eq!(e.state, "detached");
        assert!(e.fields.is_empty());
        assert_eq!(e.action, "detach");
        assert!(e.source.is_none());
    }
    r.acknowledge_sync(key, a, 4).await?;
    r.propagate(&SCHEMA, command(key, 5, Some(b), Detach(b)), |_| true)
        .await?;
    assert!(r.pending_sync(key, a, 6).await?.is_none());
});
scenario!(feat_05_tombstone, r, key, a, _b, {
    for (v, change, state) in [
        (2, Delete, "deleted"),
        (3, Restore, "active"),
        (4, Delete, "deleted"),
        (5, ForceDelete, "purged"),
    ] {
        r.propagate(&SCHEMA, command(key, v, None, change), |_| true)
            .await?;
        let event = r.pending_sync(key, a, v + 1).await?.unwrap();
        assert_eq!(event.state, state);
        if state == "purged" {
            assert!(event.fields.is_empty())
        }
    }
    assert!(
        r.propagate(&SCHEMA, command(key, 6, None, Restore), |_| true)
            .await
            .is_err()
    );
});
scenario!(feat_06_typed_mapping, r, key, a, _b, {
    let other = GlobalId::new("school", 42)?;
    r.propagate(
        &SCHEMA,
        command(other, 0, None, Create(field("name", "other"))),
        |_| true,
    )
    .await?;
    assert!(r.pending_sync(other, a, 1).await.is_err());
    r.propagate(&SCHEMA, command(other, 1, None, Attach(a, 17)), |_| true)
        .await?;
    assert_eq!(
        r.pending_sync(other, a, 2).await?.unwrap().fields["name"],
        "other"
    );
    assert_eq!(
        r.pending_sync(key, a, 2).await?.unwrap().fields["origin"],
        "initial"
    );
    let current = r.rotate(a).await?;
    assert!(r.pending_sync(key, a, 2).await.is_err());
    assert!(r.pending_sync(key, current.revision(), 2).await.is_err());
    assert!(
        r.rebind_sync(key, current.revision(), |_, _| false)
            .await
            .is_err()
    );
    r.rebind_sync(key, current.revision(), |revision, local| {
        revision == current.revision() && local == 17
    })
    .await?;
    let event = r.pending_sync(key, current.revision(), 2).await?.unwrap();
    assert_eq!(event.local_id, 17);
    assert!(r.pending_sync(key, a, 2).await.is_err());
});
scenario!(feat_07_event_origin, r, key, a, b, {
    r.propagate(&SCHEMA, command(key, 2, None, Attach(b, 20)), |_| true)
        .await?;
    r.acknowledge_sync(key, a, 3).await?;
    r.propagate(
        &SCHEMA,
        command(key, 3, Some(a), Update(field("name", "public"))),
        |_| true,
    )
    .await?;
    let event = r.pending_sync(key, b, 4).await?.unwrap();
    assert_eq!(event.source.as_ref(), Some(a.tenant_id()));
    assert_eq!(event.local_id, 20);
    assert_eq!(event.action, "update");
    assert!(r.pending_sync(key, a, 4).await?.is_none());
});
