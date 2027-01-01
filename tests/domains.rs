use stero_tenancy::{
    Authority,
    persistent_registry::{RegistryRecord, SqliteRegistry, TenantMetadata},
    run_central,
};

use std::time::Duration;
use stero_tenancy::persistent_registry::impersonation::Subject;

#[tokio::test]
async fn res_14_tamper_and_scope() -> laravel::Result<()> {
    use laravel::crypt::{Cipher, Encrypter};
    let key = Encrypter::new([4; 32], Cipher::Aes256Gcm)?;
    let dir = tempfile::tempdir()?;
    let issuer = Authority::new();
    let (r, a, b) = setup(&dir.path().join("registry"), &issuer).await;
    run_central(issuer.grant_central()?, async {
        let a = r.replace_domains(a.revision(), &["a.test"]).await?;
        let b = r.replace_domains(b.revision(), &["b.test"]).await?;
        async fn order() -> &'static str {
            "order"
        }
        let app = laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_routing(|routing, _| {
                routing.routes(|router| {
                    router.get("/orders/{order}", order);
                });
            })
            .create();
        app.scope(async || -> laravel::Result<()> {
            assert_eq!(
                r.tenant_route(a.revision(), order, 42).await?,
                "https://a.test/orders/42"
            );
            let signed = r
                .temporary_route(a.revision(), order, 42, &key, Duration::from_secs(60))
                .await?;
            r.verify_url(a.revision(), "/orders/42", &key, &signed)
                .await?;
            assert!(
                r.verify_url(a.revision(), "/orders/43", &key, &signed)
                    .await
                    .is_err()
            );
            Ok(())
        })
        .await?;
        let url = r
            .temporary_url(a.revision(), "/orders", &key, Duration::from_secs(60))
            .await?;
        r.verify_url(a.revision(), "/orders", &key, &url).await?;
        assert!(
            r.verify_url(b.revision(), "/orders", &key, &url)
                .await
                .is_err()
        );
        for bad in [
            url.replace("a.test", "evil.test"),
            url.replace("orders", "details"),
            url.replace("expires=", "expires=2"),
            url.replace("tenant=", "tenant=3"),
        ] {
            assert!(
                r.verify_url(a.revision(), "/orders", &key, &bad)
                    .await
                    .is_err()
            );
        }
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn res_20_vite_public_manifest() -> laravel::Result<()> {
    let dir = tempfile::tempdir()?;
    let issuer = Authority::new();
    let (r, a, _) = setup(&dir.path().join("registry"), &issuer).await;
    run_central(issuer.grant_central()?, async {
        let a = r.replace_domains(a.revision(), &["a.test"]).await?;
        let manifest = |file: &str| serde_json::json!({"app":{"file":file,"isEntry":true}});
        let good = manifest("assets/app-a1b2c3d4.js");
        assert_eq!(
            r.vite_asset(a.revision(), &good, "app").await?,
            "https://a.test/build/assets/app-a1b2c3d4.js"
        );
        for file in [
            "https://evil.test/app.js",
            "assets/../private-a1b2c3d4.js",
            "assets/app.js",
        ] {
            assert!(
                r.vite_asset(a.revision(), &manifest(file), "app")
                    .await
                    .is_err()
            );
        }
        Ok(())
    })
    .await?
}
#[path = "domains/sync.rs"]
mod sync;

#[tokio::test]
async fn feat_08_single_redemption() {
    let dir = tempfile::tempdir().unwrap();
    let issuer = Authority::new();
    let (r, a, b) = setup(&dir.path().join("registry"), &issuer).await;
    run_central(issuer.grant_central().unwrap(), async {
        r.install_impersonation().await?;
        let who = Subject {
            actor: 1,
            user: 2,
            owner: a.revision(),
        };
        let ttl = Duration::from_secs(60);
        assert!(r.issue_impersonation(who, ttl, |_| false).await.is_err());
        let token = r.issue_impersonation(who, ttl, |_| true).await?;
        assert!(r.redeem_impersonation(who, "bad").await.is_err());
        assert!(
            r.redeem_impersonation(
                Subject {
                    owner: b.revision(),
                    ..who
                },
                token.expose()
            )
            .await
            .is_err()
        );
        let (x, y) = tokio::join!(
            r.redeem_impersonation(who, token.expose()),
            r.redeem_impersonation(who, token.expose())
        );
        assert_ne!(x.is_ok(), y.is_ok());
        assert!(r.redeem_impersonation(who, token.expose()).await.is_err());
        Ok::<_, laravel::Error>(())
    })
    .await
    .unwrap()
    .unwrap();
}

#[tokio::test]
async fn feat_09_expiration_revocation_and_purge() {
    let dir = tempfile::tempdir().unwrap();
    let issuer = Authority::new();
    let (r, a, _) = setup(&dir.path().join("registry"), &issuer).await;
    run_central(issuer.grant_central().unwrap(), async {
        r.install_impersonation().await?;
        let who = Subject {
            actor: 1,
            user: 2,
            owner: a.revision(),
        };
        let token = r
            .issue_impersonation(who, Duration::from_secs(60), |_| true)
            .await?;
        let expired = r
            .issue_impersonation(who, Duration::from_millis(1), |_| true)
            .await?;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(r.redeem_impersonation(who, expired.expose()).await.is_err());
        assert_eq!(r.expired_impersonation(true).await?, 1);
        assert_eq!(r.purge_expired_impersonation().await?, 1);
        let session = r.redeem_impersonation(who, token.expose()).await?;
        assert!(
            r.check_session(Subject { actor: 3, ..who }, session.expose())
                .await
                .is_err()
        );
        r.check_session(who, session.expose()).await?;
        r.revoke_impersonation(who, session.expose()).await?;
        assert!(r.check_session(who, session.expose()).await.is_err());
        Ok::<_, laravel::Error>(())
    })
    .await
    .unwrap()
    .unwrap();
}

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
async fn feat_10_verified_destination() {
    let dir = tempfile::tempdir().unwrap();
    let issuer = Authority::new();
    let (r, a, b) = setup(&dir.path().join("registry"), &issuer).await;
    run_central(issuer.grant_central().unwrap(), async {
        let a = r.replace_domains(a.revision(), &["a.test"]).await.unwrap();
        let b = r.replace_domains(b.revision(), &["b.test"]).await.unwrap();
        let allowed = ["/orders"];
        assert_eq!(
            r.redirect_url(a.revision(), "a.test", "/orders?page=3", &allowed)
                .await
                .unwrap(),
            "https://a.test/orders?page=3"
        );
        for path in [
            "//evil.test",
            "https://evil.test",
            "/%2fescape",
            "/orders?token=x",
            "/orders?page=1&secret=x",
            "/orders#x",
            "/../orders",
        ] {
            assert!(
                r.redirect_url(a.revision(), "a.test", path, &[path, "/orders"])
                    .await
                    .is_err()
            );
        }
        assert!(
            r.redirect_url(b.revision(), "a.test", "/orders", &allowed)
                .await
                .is_err()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn res_15_request_free_host_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let issuer = Authority::new();
    let (r, a, _) = setup(&dir.path().join("registry"), &issuer).await;
    run_central(issuer.grant_central().unwrap(), async {
        assert!(r.background_url(a.revision(), "/orders").await.is_err());
        let a = r.replace_domains(a.revision(), &["a.test"]).await.unwrap();
        assert_eq!(
            r.background_url(a.revision(), "/orders").await.unwrap(),
            "https://a.test/orders"
        );
        let changed = r
            .replace_domains(a.revision(), &["a.test", "alias.test"])
            .await
            .unwrap();
        for owner in [a.revision(), changed.revision()] {
            assert!(r.background_url(owner, "/orders").await.is_err());
        }
    })
    .await
    .unwrap();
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
    use stero_tenancy::durable::{DurableAuthority, run_durable_tenant};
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
