use rust_tenancy_lab::{
    Authority,
    persistent_registry::{RegistryRecord, SqliteRegistry, TenantMetadata},
    run_central,
};

async fn setup(
    path: &std::path::Path,
    issuer: &Authority,
) -> (SqliteRegistry, RegistryRecord, RegistryRecord) {
    run_central(issuer.grant_central().unwrap(), async {
        let registry = SqliteRegistry::create_sqlite(&issuer.verifier(), path)
            .await
            .unwrap();
        let create = async |s: &str| {
            registry
                .create(&s.parse().unwrap(), &TenantMetadata::default())
                .await
                .unwrap()
        };
        let a = create("school-a").await;
        let b = create("school-b").await;
        (registry, a, b)
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn normalized_names_transfer_atomically_and_fence_both_owners() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("central.sqlite");
    let issuer = Authority::new();
    let (r, a, b) = setup(&path, &issuer).await;
    assert!(r.replace_domains(a.revision(), &["a.test"]).await.is_err());
    run_central(issuer.grant_central().unwrap(), async {
        for bad in [
            "",
            "a..test",
            "*.test",
            "a.test.",
            "a.test:443",
            "https://a.test",
            "-a.test",
            "a-.test",
            "127.0.0.1",
            "é.test",
        ] {
            assert!(r.resolve_domain(bad).await.is_err());
            assert!(r.replace_domains(a.revision(), &[bad]).await.is_err());
        }
        assert!(r.resolve_domain("unused.test").await.unwrap().is_none());
        assert!(
            r.replace_domains(a.revision(), &["A.test", "a.TEST"])
                .await
                .is_err()
        );
        let a = r
            .replace_domains(a.revision(), &["A.Test", "alias.test"])
            .await
            .unwrap();
        let b = r.replace_domains(b.revision(), &["b.test"]).await.unwrap();
        assert!(
            r.replace_domains(b.revision(), &["alias.TEST"])
                .await
                .is_err()
        );
        assert_eq!(r.resolve_domain("B.TEST").await.unwrap(), Some(b.clone()));
        assert_eq!(
            r.resolve_domain("ALIAS.test").await.unwrap(),
            Some(a.clone())
        );
        assert!(
            r.transfer_domain("a.test", b.revision(), a.revision())
                .await
                .is_err()
        );
        let (left, right) = r
            .transfer_domain("A.test", a.revision(), b.revision())
            .await
            .unwrap();
        assert!(r.verify_current(a.revision()).await.is_err());
        assert!(r.verify_current(b.revision()).await.is_err());
        assert!(
            r.transfer_domain("alias.test", left.revision(), b.revision())
                .await
                .is_err()
        );
        let reopened = SqliteRegistry::open_sqlite(&issuer.verifier(), &path)
            .await
            .unwrap();
        assert_eq!(
            reopened.domains(left.revision()).await.unwrap(),
            ["alias.test"]
        );
        assert_eq!(
            reopened.domains(right.revision()).await.unwrap(),
            ["b.test", "a.test"]
        );
        assert_eq!(
            reopened.resolve_domain("a.test").await.unwrap(),
            Some(right.clone())
        );
        reopened.retire(right.revision()).await.unwrap();
        for name in ["a.test", "b.test"] {
            assert!(r.resolve_domain(name).await.unwrap().is_none());
        }
        let empty = r.replace_domains(left.revision(), &[]).await.unwrap();
        assert!(r.domains(empty.revision()).await.unwrap().is_empty());
    })
    .await
    .unwrap();
    assert!(r.resolve_domain("a.test").await.is_err());
    assert!(
        r.transfer_domain("a.test", a.revision(), b.revision())
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn primary_and_alias_claims_have_one_winner() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("central.sqlite");
    let issuer = Authority::new();
    let (r, a, b) = setup(&path, &issuer).await;
    let other = Authority::new();
    let second = run_central(
        other.grant_central().unwrap(),
        SqliteRegistry::open_sqlite(&other.verifier(), &path),
    )
    .await
    .unwrap()
    .unwrap();
    let barrier = tokio::sync::Barrier::new(2);
    let (x, y) = tokio::join!(
        run_central(issuer.grant_central().unwrap(), async {
            barrier.wait().await;
            r.replace_domains(a.revision(), &["SHARED.test"]).await
        }),
        run_central(other.grant_central().unwrap(), async {
            barrier.wait().await;
            second
                .replace_domains(b.revision(), &["b.test", "shared.TEST"])
                .await
        })
    );
    let (x, y) = (x.unwrap(), y.unwrap());
    assert_ne!(x.is_ok(), y.is_ok());
    run_central(issuer.grant_central().unwrap(), async {
        assert_eq!(
            r.resolve_domain("shared.test").await.unwrap(),
            Some(x.or(y).unwrap())
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn transfer_invalidates_an_authorized_but_unconsumed_grant() {
    use rust_tenancy_lab::durable::{DurableAuthority, run_durable_tenant};
    let dir = tempfile::tempdir().unwrap();
    let issuer = Authority::new();
    let (registry, a, b) = setup(&dir.path().join("central.sqlite"), &issuer).await;
    issuer.activate(a.tenant_id()).unwrap();
    let registry = std::sync::Arc::new(registry);
    let authority = DurableAuthority::new(issuer.clone(), registry.clone()).unwrap();
    let grant = run_central(issuer.grant_central().unwrap(), async {
        registry
            .replace_domains(a.revision(), &["school.test"])
            .await
            .unwrap();
        let owner = registry
            .resolve_domain("school.test")
            .await
            .unwrap()
            .unwrap();
        let candidate = authority.observe(owner.tenant_id()).await.unwrap();
        assert_eq!(candidate.revision(), owner.revision());
        let grant = authority.authorize(candidate).unwrap();
        registry
            .transfer_domain("school.test", owner.revision(), b.revision())
            .await
            .unwrap();
        grant
    })
    .await
    .unwrap();
    let result: laravel::Result<()> =
        run_durable_tenant(grant, async { panic!("stale domain owner admitted") }).await;
    assert!(result.is_err());
}
