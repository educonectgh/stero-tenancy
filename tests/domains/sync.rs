use super::*;
use rust_tenancy_lab::persistent_registry::{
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
fn command<'a>(
    key: GlobalId,
    expected: i64,
    source: Option<&'a RegistryRevision>,
    change: rust_tenancy_lab::persistent_registry::sync::Change<'a>,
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
