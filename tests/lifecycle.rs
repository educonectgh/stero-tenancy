use rust_tenancy_lab::{
    Authority,
    persistent_registry::{Mutation, SqliteRegistry, Stage, TenantMetadata, TenantMutation},
    run_central,
};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn registry_events_pair_only_on_committed_transactions() -> laravel::Result<()> {
    let dir = tempfile::tempdir()?;
    let issuer = Authority::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    let output = log.clone();
    let take = || std::mem::take(&mut *log.lock().unwrap());
    let paired = |size: usize| {
        let entries: Vec<(Stage, Mutation)> = take();
        assert_eq!(entries.len(), 2 * size);
        for i in 0..size {
            assert_eq!(entries[i].0, Stage::Before);
            assert_eq!(entries[size + i].0, Stage::Committed);
            assert!(entries[i].1 == entries[size + i].1);
        }
        entries
            .into_iter()
            .take(size)
            .map(|(_, m)| m)
            .collect::<Vec<_>>()
    };
    let r = run_central(
        issuer.grant_central()?,
        SqliteRegistry::create_sqlite(&issuer.verifier(), dir.path().join("central.sqlite")),
    )
    .await??
    .with_observer(move |stage, event| output.lock().unwrap().push((stage, event.clone())));
    let a = "a".parse()?;
    let b = "b".parse()?;
    let meta = TenantMetadata::default();
    assert!(r.create(&a, &meta).await.is_err());
    assert!(take().is_empty());
    run_central(issuer.grant_central()?, async {
        let first = r.create(&a, &meta).await?;
        assert!(matches!(
            &paired(1)[0],
            Mutation::Tenant { tenant, revision: 1, kind: TenantMutation::Created } if tenant == &a
        ));
        assert!(r.create(&a, &meta).await.is_err());
        assert!(matches!(
            &take()[..],
            [(Stage::Before, Mutation::Tenant { .. })]
        ));
        let second = r.create(&b, &meta).await?;
        paired(1);
        let profile = TenantMetadata::parse(r#"{"level":2}"#)?;
        let first = r.replace_metadata(first.revision(), &profile).await?;
        assert!(matches!(
            &paired(1)[0],
            Mutation::Tenant { tenant, revision: 2, kind: TenantMutation::MetadataChanged }
                if tenant == &a
        ));
        let first = r
            .replace_domains(first.revision(), &["A.Test", "z.test"])
            .await?;
        assert!(matches!(
            &paired(2)[0],
            Mutation::Domain { name, before: None, after: Some(owner) }
                if name == "a.test" && owner.tenant == a && owner.primary
        ));
        assert!(
            r.replace_domains(second.revision(), &["a.test"])
                .await
                .is_err()
        );
        assert!(matches!(
            &take()[..],
            [(Stage::Before, Mutation::Domain { .. })]
        ));
        let (left, _) = r
            .transfer_domain("a.test", first.revision(), second.revision())
            .await?;
        let events = paired(2);
        assert!(matches!(
            &events[0],
            Mutation::Domain { name, before: Some(old), after: Some(new) }
                if name == "a.test" && old.tenant == a && new.tenant == b
        ));
        assert!(matches!(
            &events[1],
            Mutation::Domain { name, before: Some(old), after: Some(new) }
                if name == "z.test" && !old.primary && new.primary
        ));
        let rotated = r.rotate(left.revision()).await?;
        assert!(matches!(
            &paired(1)[0],
            Mutation::Tenant { tenant, kind: TenantMutation::Rotated, revision }
                if tenant == &a && *revision == rotated.revision().number()
        ));
        r.retire(rotated.revision()).await?;
        let events = paired(2);
        assert!(matches!(
            &events[0],
            Mutation::Tenant { tenant, kind: TenantMutation::Retired, .. } if tenant == &a
        ));
        assert!(matches!(
            &events[1],
            Mutation::Domain { name, before: Some(old), after: None }
                if name == "z.test" && old.tenant == a
        ));
        Ok(())
    })
    .await?
}
