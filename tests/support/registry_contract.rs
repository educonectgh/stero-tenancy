//! Shared synthetic contract fixture. Both handles must refer to the same
//! empty or test-only central store and be bound to the supplied issuer.

use std::sync::Mutex;

use rust_tenancy_lab::{
    Authority, TenantId,
    audit::{Action, Actor, Outcome},
    persistent_registry::{
        CentralRegistry, DomainOwner, Mutation, RegistryError, Stage, TenantIdGenerator,
        TenantMetadata, TenantMutation,
    },
    run_central, run_tenant,
};

struct Fixed(TenantId);

impl TenantIdGenerator for Fixed {
    fn generate(&self) -> Result<TenantId, RegistryError> {
        Ok(self.0.clone())
    }
}

pub async fn exercise<R: CentralRegistry>(
    issuer: &Authority,
    registry: &R,
    second: &R,
) -> laravel::Result<()> {
    let a = TenantId::from_key("777")?;
    let b = TenantId::from_key(&777_i64)?;
    let metadata = TenantMetadata::parse(r#"{"label":"contract"}"#)?;
    let changed = TenantMetadata::parse(r#"{"label":"changed"}"#)?;
    assert_ne!(a, b);

    assert!(registry.get(&a).await.is_err());
    assert!(registry.list().await.is_err());
    assert!(registry.create(&a, &metadata).await.is_err());
    let foreign = Authority::new();
    run_central(foreign.grant_central()?, async {
        assert!(registry.get(&a).await.is_err());
        assert!(registry.create(&a, &metadata).await.is_err());
    })
    .await?;
    issuer.activate(&a)?;
    run_tenant(
        issuer.grant_tenant(issuer.verifier().snapshot_tenant(&a)?)?,
        async {
            assert!(registry.get(&a).await.is_err());
            assert!(registry.create(&a, &metadata).await.is_err());
            assert!(
                registry
                    .resolve_domain("contract.example.test")
                    .await
                    .is_err()
            );
        },
    )
    .await?;

    run_central(issuer.grant_central()?, async {
        let a0 = registry.create(&a, &metadata).await?;
        let b0 = second.create(&b, &metadata).await?;
        assert_eq!(a0.revision().number(), 1);
        assert_eq!(b0.revision().number(), 1);
        assert_eq!(second.find(&a).await?, Some(a.clone()));
        assert_eq!(second.get(&b).await?, Some(b0.clone()));
        assert_eq!(
            registry
                .create_generated(&Fixed(a.clone()), None, &metadata, 2)
                .await
                .unwrap_err()
                .downcast_ref::<RegistryError>(),
            Some(&RegistryError::CollisionLimit),
        );

        let records = registry.list().await?;
        assert!(records.windows(2).all(|pair| {
            pair[0].tenant_id().canonical_bytes() < pair[1].tenant_id().canonical_bytes()
        }));
        assert!(records.contains(&a0) && records.contains(&b0));

        let a1 = registry.replace_metadata(a0.revision(), &changed).await?;
        assert_eq!(a1.revision().number(), 2);
        assert_eq!(second.get(&a).await?.unwrap().metadata(), &changed);
        assert_eq!(
            second
                .verify_current(a0.revision())
                .await
                .unwrap_err()
                .downcast_ref::<RegistryError>(),
            Some(&RegistryError::StaleRevision),
        );
        let a2 = registry
            .replace_domains(
                a1.revision(),
                &[
                    "Contract.Example.test",
                    "z-contract.example.test",
                    "a-contract.example.test",
                ],
            )
            .await?;
        assert_eq!(
            second.domains(a2.revision()).await?,
            vec![
                "contract.example.test",
                "a-contract.example.test",
                "z-contract.example.test",
            ],
        );

        // A conflict after the first proposed name must roll back both the
        // change of domain ownership and the revision of the losing record.
        assert!(
            second
                .replace_domains(
                    b0.revision(),
                    &["unclaimed-contract.example.test", "contract.example.test"],
                )
                .await
                .is_err()
        );
        assert_eq!(second.get(&b).await?, Some(b0.clone()));
        assert!(
            registry
                .resolve_domain("unclaimed-contract.example.test")
                .await?
                .is_none()
        );

        let (a3, b1) = second
            .transfer_domain("CONTRACT.EXAMPLE.TEST", a2.revision(), b0.revision())
            .await?;
        assert_eq!(a3.revision().number(), a2.revision().number() + 1);
        assert_eq!(b1.revision().number(), b0.revision().number() + 1);
        assert_eq!(
            registry.resolve_domain("contract.example.test").await?,
            Some(b1.clone()),
        );
        assert_eq!(
            registry.domains(a3.revision()).await?,
            vec!["a-contract.example.test", "z-contract.example.test"],
        );

        // Two independent handles compare the same prior revision. A busy
        // loser may return a storage error; it must not commit another bump.
        let (left, right) =
            tokio::join!(registry.rotate(a3.revision()), second.rotate(a3.revision()),);
        assert_ne!(left.is_ok(), right.is_ok());
        let current = registry.get(&a).await?.unwrap();
        assert_eq!(current.revision().number(), a3.revision().number() + 1);
        // Once contention clears, a retry with the old token must fail CAS.
        assert_eq!(
            second
                .rotate(a3.revision())
                .await
                .unwrap_err()
                .downcast_ref::<RegistryError>(),
            Some(&RegistryError::StaleRevision),
        );
        registry.verify_current(current.revision()).await?;
        let removed = registry.retire(current.revision()).await?;
        assert!(!removed.is_active());
        assert_eq!(second.get(&a).await?, Some(removed));
        assert!(second.find(&a).await?.is_none());
        assert!(
            second
                .resolve_domain("a-contract.example.test")
                .await?
                .is_none()
        );
        assert!(second.create(&a, &metadata).await.is_err());
        assert_eq!(registry.get(&b).await?, Some(b1));
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

/// Exercise shared lifecycle notifications and issuer-local denial evidence
/// through the contract rather than via driver-specific entry points.
pub async fn exercise_lifecycle<R: CentralRegistry>(
    issuer: &Authority,
    registry: &R,
    second: &R,
    events: &Mutex<Vec<(Stage, Mutation)>>,
) -> laravel::Result<()> {
    let a = TenantId::from_key("lifecycle-contract-a")?;
    let b = TenantId::from_key("lifecycle-contract-b")?;
    let meta = TenantMetadata::default();
    let changed = TenantMetadata::parse(r#"{"label":"changed"}"#)?;
    let host = "lifecycle-contract.example.test";
    let (a0, b0) = run_central(issuer.grant_central()?, async {
        let a0 = registry.create(&a, &meta).await?;
        let b0 = registry.create(&b, &meta).await?;
        Ok::<_, laravel::Error>((a0, b0))
    })
    .await??;
    let created = Mutation::Tenant {
        tenant: a.clone(),
        revision: 1,
        kind: TenantMutation::Created,
    };
    {
        let entries = events.lock().unwrap();
        assert!(entries.contains(&(Stage::Before, created.clone())));
        assert!(entries.contains(&(Stage::Committed, created)));
    }
    assert!(registry.rotate(a0.revision()).await.is_err());
    let entry = issuer.audit_entries()?.pop().unwrap();
    assert_eq!(entry.action, Action::Rotate);
    assert_eq!(entry.actor, Actor::Missing);
    assert_eq!(entry.target, Some(issuer.audit_tag(&a)));
    assert_eq!(entry.outcome, Outcome::Denied);

    run_central(issuer.grant_central()?, async {
        let a1 = registry.replace_metadata(a0.revision(), &changed).await?;
        let a2 = registry.rotate(a1.revision()).await?;
        let a3 = registry.replace_domains(a2.revision(), &[host]).await?;
        assert!(second.rotate(a2.revision()).await.is_err());
        let count = events.lock().unwrap().len();
        assert!(
            registry
                .replace_domains(b0.revision(), &[host])
                .await
                .is_err()
        );
        {
            let entries = events.lock().unwrap();
            assert!(
                entries[count..]
                    .iter()
                    .all(|(stage, _)| *stage == Stage::Before)
            );
        }
        assert_eq!(second.get(&b).await?, Some(b0.clone()));
        let (a4, b1) = registry
            .transfer_domain(host, a3.revision(), b0.revision())
            .await?;
        let transfer = Mutation::Domain {
            name: host.to_owned(),
            before: Some(DomainOwner {
                tenant: a.clone(),
                primary: true,
            }),
            after: Some(DomainOwner {
                tenant: b.clone(),
                primary: true,
            }),
        };
        let retired = registry.retire(b1.revision()).await?;
        assert!(!retired.is_active());
        assert!(second.resolve_domain(host).await?.is_none());
        assert_eq!(second.get(&a).await?, Some(a4));
        {
            let entries = events.lock().unwrap();
            assert!(entries.contains(&(Stage::Before, transfer.clone())));
            assert!(entries.contains(&(Stage::Committed, transfer)));
            for (id, revision, kind) in [
                (&a, 2, TenantMutation::MetadataChanged),
                (&a, 3, TenantMutation::Rotated),
                (&b, 3, TenantMutation::Retired),
            ] {
                let event = Mutation::Tenant {
                    tenant: id.clone(),
                    revision,
                    kind,
                };
                assert!(entries.contains(&(Stage::Before, event.clone())));
                assert!(entries.contains(&(Stage::Committed, event)));
            }
        }
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}
