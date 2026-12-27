#[path = "support/isolated.rs"]
mod isolated;
use isolated::Isolated;
use rust_tenancy_lab::{
    Authority, ScopeError,
    audit::{Action, Actor, Outcome},
    current_tenant,
    database::TenantDatabases,
    durable::run_durable_tenant,
    run_central,
};
use std::num::NonZeroU64;

#[tokio::test]
async fn parallel_resets_and_unwind_remove_only_their_own_resources() -> laravel::Result<()> {
    let (a, b) = tokio::try_join!(Isolated::new(), Isolated::new())?;
    let path = a.directory.path().to_owned();
    assert_ne!(path, b.directory.path());
    let grant = a.grant().await?;
    let failed = tokio::spawn(async move {
        let _fixture = a;
        run_durable_tenant::<(), _>(grant, async { panic!("synthetic cancellation by panic") })
            .await
    })
    .await;
    assert!(failed.unwrap_err().is_panic());
    assert!(!path.exists());
    assert!(b.directory.path().exists());
    run_durable_tenant(b.grant().await?, async {
        assert_eq!(&current_tenant()?, b.record.tenant_id());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn rejected_admin_and_boot_paths_retain_only_opaque_evidence() -> laravel::Result<()> {
    let f = Isolated::new().await?;
    let revision = f.record.revision();
    for reserved in ["primary_domain", "DOMAINS"] {
        assert!(
            rust_tenancy_lab::persistent_registry::TenantMetadata::new(
                serde_json::json!({(reserved):"ignored.test"})
            )
            .is_err()
        );
    }
    let tag = f.issuer.audit_tag(f.record.tenant_id());
    let admin = NonZeroU64::new(21).unwrap();
    assert!(f.registry.retire(revision).await.is_err());
    let foreign = Authority::new();
    assert!(
        run_central(foreign.grant_central()?, f.registry.rotate(revision))
            .await?
            .is_err()
    );
    run_durable_tenant(f.grant().await?, async {
        assert!(f.registry.retire(revision).await.is_err());
        Ok(())
    })
    .await?;
    run_central(f.issuer.grant_central_for(admin)?, async {
        assert!(
            f.registry
                .replace_domains(revision, &["private.example:443"])
                .await
                .is_err()
        );
        assert!(
            TenantDatabases::sqlite_durable(
                f.registry.clone(),
                [(
                    revision.tenant_id().clone(),
                    "internal".into(),
                    f.directory.path().join("central.sqlite")
                )]
            )
            .await
            .is_err()
        );
        f.registry.verify_current(revision).await
    })
    .await??;
    let entries = f.issuer.audit_entries()?;
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[0].actor, Actor::Missing);
    assert_eq!(entries[1].actor, Actor::Foreign);
    assert_eq!(entries[2].actor, Actor::Tenant(tag));
    assert_eq!(entries[3].actor, Actor::Central(Some(admin)));
    assert_eq!(entries[3].action, Action::Domains);
    assert_eq!(entries[4].action, Action::Catalog);
    assert!(entries[..4].iter().all(|e| e.target == Some(tag)));
    assert!(entries.iter().all(|e| e.outcome == Outcome::Denied));
    let log = format!("{entries:?}");
    for secret in [
        "private-school-marker",
        "private.example",
        "internal",
        "central.sqlite",
    ] {
        assert!(!log.contains(secret));
    }
    for _ in 0..260 {
        assert!(f.registry.retire(revision).await.is_err());
    }
    assert_eq!(f.issuer.audit_entries()?.len(), 256);
    Ok(())
}

#[tokio::test]
async fn rejected_local_mutations_record_redacted_actor_and_target() -> laravel::Result<()> {
    let issuer = Authority::new();
    let active = "private-active-school".parse()?;
    let missing = "private-missing-school".parse()?;
    let actor = NonZeroU64::new(19).unwrap();

    issuer.activate(&active)?;
    run_central(issuer.grant_central_for(actor)?, async {
        assert_eq!(issuer.activate(&active), Err(ScopeError::Conflict));
        assert_eq!(issuer.retire(&missing), Err(ScopeError::Stale));
        assert_eq!(issuer.rotate_tenant(&missing), Err(ScopeError::Stale));
        issuer.rotate_tenant(&active)
    })
    .await??;

    let entries = issuer.audit_entries()?;
    assert_eq!(entries.len(), 3);
    for (entry, (action, target)) in entries.iter().zip([
        (Action::Activate, &active),
        (Action::Retire, &missing),
        (Action::Rotate, &missing),
    ]) {
        assert_eq!(entry.actor, Actor::Central(Some(actor)));
        assert_eq!(entry.action, action);
        assert_eq!(entry.target, Some(issuer.audit_tag(target)));
        assert_eq!(entry.destination, None);
        assert_eq!(entry.outcome, Outcome::Denied);
    }
    assert!(!format!("{entries:?}").contains("private-"));
    Ok(())
}
