use super::*;
use laravel::crypt::{Cipher, Encrypter};
use std::{collections::HashMap, sync::Mutex, time::Duration};
use stero_tenancy::resources::*;

const TTL: Duration = Duration::from_secs(300);
type Result<T = ()> = laravel::Result<T>;

async fn memory(node: &Node) -> Result<Store> {
    run_central(node.issuer.grant_central()?, async {
        Store::memory(node.registry.clone(), "test")
    })
    .await?
}
async fn sqlite(node: &Node, file: &Path, owner: Option<TenantId>) -> Result<Store> {
    run_central(
        node.issuer.grant_central()?,
        Store::sqlite(node.registry.clone(), "test", file, owner),
    )
    .await?
}
async fn shared(f: &Fixture) -> Result<Store> {
    let file = f.directory.path().join("store.sqlite");
    std::fs::File::create_new(&file)?;
    sqlite(&f.first, &file, None).await
}

async fn isolation(f: &Fixture, store: &Store) -> Result {
    let [a, b] = &f.ids;
    let cache = store.cache();
    let global = store.global();
    assert!(cache.clear(None).await.is_err());
    run_central(f.first.issuer.grant_central()?, async {
        assert!(cache.get("same").await.is_err());
        global.put("same", "central", None, TTL).await
    })
    .await??;
    for id in &f.ids {
        run_durable_tenant(f.first.grant(id).await, async {
            assert!(global.get("same").await.is_err());
            assert_eq!(cache.get("same").await?, None);
            cache
                .put_many(
                    &[("same", id.as_str()), ("x", "sample")],
                    Some("users"),
                    TTL,
                )
                .await?;
            cache.put("private", "keep", None, TTL).await?;
            assert!(!cache.compare_exchange("same", "other", "invalid").await?);
            assert!(cache.compare_exchange("x", "sample", "changed").await?);
            assert_eq!(
                cache.get_many(&["same", "x"]).await?,
                vec![Some(id.as_str().into()), Some("changed".into())]
            );
            assert!(
                cache
                    .put_many(&[("x", "bad"), ("../", "bad")], None, TTL)
                    .await
                    .is_err()
            );
            assert_eq!(cache.get("x").await?.as_deref(), Some("changed"));
            Ok(())
        })
        .await?;
    }
    let lock = run_durable_tenant(f.first.grant(a).await, async {
        cache.clear(Some("users")).await?;
        assert_eq!(cache.get("same").await?, None);
        assert!(cache.delete("private").await?);
        let lock = cache.lock("job", TTL).await?.unwrap();
        cache.clear(None).await?;
        assert!(cache.lock("job", TTL).await?.is_none());
        Ok(lock)
    })
    .await?;
    run_durable_tenant(f.first.grant(b).await, async {
        let own = cache.lock("job", TTL).await?.unwrap();
        assert!(!cache.unlock(&lock).await?);
        assert!(cache.unlock(&own).await?);
        assert_eq!(cache.get("same").await?.as_deref(), Some(b.as_str()));
        Ok(())
    })
    .await?;
    run_durable_tenant(f.first.grant(a).await, async {
        assert!(cache.unlock(&lock).await?);
        Ok(())
    })
    .await?;
    assert_eq!(
        run_central(f.first.issuer.grant_central()?, global.get("same"))
            .await??
            .as_deref(),
        Some("central")
    );
    Ok(())
}

#[tokio::test]
async fn res_01_cache_tags_and_authorized_global() -> Result {
    let f = Fixture::new().await;
    isolation(&f, &memory(&f.first).await?).await
}

#[tokio::test]
async fn guarded_typed_cache_reauthorizes_after_tenant_switch_and_rotation() -> Result {
    let f = Fixture::new().await;
    let [a, b] = &f.ids;
    let store = memory(&f.first).await?;
    let cache = store.tenant_cache();
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .create();
    app.scope(async || {
        run_durable_tenant(f.first.grant(a).await, async {
            cache.put("profile", "A", TTL).await?;
            assert_eq!(cache.get::<String>("profile").await?.as_deref(), Some("A"));
            assert_eq!(cache.get::<String>("absent").await?, None);
            #[derive(serde::Serialize)]
            struct Profile {
                z: i64,
                a: i64,
            }
            cache.put("object", Profile { z: 1, a: 2 }, TTL).await?;
            let observed = cache
                .get::<std::collections::BTreeMap<String, i64>>("object")
                .await?
                .unwrap();
            let mut updated = observed.clone();
            updated.insert("a".into(), 3);
            assert!(
                cache
                    .compare_and_swap("object", Some(&observed), updated.clone(), TTL)
                    .await?
            );
            assert_eq!(cache.get("object").await?, Some(updated));
            Ok(())
        })
        .await?;
        assert!(cache.get::<String>("profile").await.is_err());
        run_durable_tenant(f.first.grant(b).await, async {
            assert_eq!(
                cache.get_many::<String>(&["profile", "absent"]).await?,
                [None, None]
            );
            cache.put("profile", "B", TTL).await?;
            cache.put("absent", "B", TTL).await?;
            Ok(())
        })
        .await?;
        run_central(f.first.issuer.grant_central()?, async {
            assert!(cache.get::<String>("profile").await.is_err());
            assert!(
                cache
                    .get_many::<String>(&["profile", "absent"])
                    .await
                    .is_err()
            );
        })
        .await?;
        run_durable_tenant(f.first.grant(a).await, async {
            assert_eq!(
                cache.get_many::<String>(&["profile", "absent"]).await?,
                [Some("A".into()), None]
            );
            Ok(())
        })
        .await?;
        f.second.rotate(a).await;
        run_durable_tenant(f.first.grant(a).await, async {
            assert_eq!(cache.get::<String>("profile").await?, None);
            assert!(!cache.has("profile").await?);
            Ok(())
        })
        .await?;
        run_durable_tenant(f.first.grant(b).await, async {
            assert_eq!(cache.get::<String>("profile").await?.as_deref(), Some("B"));
            Ok(())
        })
        .await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn res_02_res_10_memory_and_sqlite_concurrent_cache_and_sessions() -> Result {
    let f = Fixture::new().await;
    concurrent_cache_and_sessions(&f, memory(&f.first).await?).await?;
    concurrent_cache_and_sessions(&f, shared(&f).await?).await
}

#[tokio::test]
async fn res_02_sqlite_prefix_bulk_and_concurrent_cas() -> Result {
    let f = Fixture::new().await;
    let store = shared(&f).await?;
    isolation(&f, &store).await?;
    let other = sqlite(&f.second, &f.directory.path().join("store.sqlite"), None).await?;
    let a = &f.ids[0];
    let x = store.cache();
    let y = other.cache();
    run_durable_tenant(f.first.grant(a).await, x.put("one", "0", None, TTL)).await?;
    let (left, right) = tokio::join!(
        run_durable_tenant(f.first.grant(a).await, x.compare_exchange("one", "0", "1")),
        run_durable_tenant(f.second.grant(a).await, y.compare_exchange("one", "0", "2"))
    );
    assert_ne!(left?, right?);
    f.second.rotate(a).await;
    assert_eq!(
        run_durable_tenant(f.first.grant(a).await, x.get("one")).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn res_03_database_placement_and_outage() -> Result {
    let f = Fixture::new().await;
    let [a, b] = &f.ids;
    let file = f.directory.path().join("a.sqlite");
    assert!(
        sqlite(&f.first, &f.directory.path().join("central.sqlite"), None)
            .await
            .is_err()
    );
    assert!(
        sqlite(&f.first, &f.mappings[0].2, Some(b.clone()))
            .await
            .is_err()
    );
    std::fs::File::create_new(&file)?;
    let store = sqlite(&f.first, &file, Some(a.clone())).await?;
    assert!(sqlite(&f.first, &file, Some(b.clone())).await.is_err());
    assert!(sqlite(&f.first, &file, None).await.is_err());
    let cache = store.cache();
    run_durable_tenant(f.first.grant(a).await, cache.put("x", "A", None, TTL)).await?;
    assert!(
        run_durable_tenant(f.first.grant(b).await, cache.get("x"))
            .await
            .is_err()
    );
    assert!(
        run_central(f.first.issuer.grant_central()?, store.global().get("x"))
            .await?
            .is_err()
    );
    let sessions = login(&f, store, None, "web", TTL).await?;
    let cookie = issue(&f, a, &sessions).await?;
    assert!(
        run_durable_tenant(f.first.grant(b).await, sessions.end(&cookie))
            .await
            .is_err()
    );
    let manager = DatabaseManager::new(&Database::default(), ".");
    manager.add_connection(
        "cut",
        ConnectionConfig::sqlite(SqliteOptions::new().filename(&file)),
    );
    manager
        .connection("cut")?
        .query("DROP TABLE tenancy_resources")
        .statement()
        .await?;
    assert!(
        run_durable_tenant(f.first.grant(a).await, cache.get("x"))
            .await
            .is_err()
    );
    assert!(
        run_durable_tenant(f.first.grant(a).await, sessions.end(&cookie))
            .await
            .is_err()
    );
    assert!(f.first.drain(a).await.is_drained());
    Ok(())
}

#[tokio::test]
async fn res_03_unacknowledged_store_write_retains_operation_fence() -> Result {
    let f = Fixture::new().await;
    let file = f.directory.path().join("store.sqlite");
    std::fs::File::create_new(&file)?;
    let store = sqlite(&f.first, &file, None).await?;
    let [a, b] = &f.ids;
    let conn = fixture_connection(&file)?;
    conn.query(
        "CREATE TRIGGER failed_write BEFORE INSERT ON tenancy_resources
                BEGIN SELECT RAISE(ABORT, 'store write failed'); END",
    )
    .statement()
    .await?;
    let cache = store.cache();
    assert!(
        run_durable_tenant(f.first.grant(a).await, cache.put("x", "A", None, TTL))
            .await
            .is_err()
    );
    assert_eq!(f.first.drain(a).await.operations, 1);

    conn.query("DROP TRIGGER failed_write").statement().await?;
    f.second.rotate(a).await;
    assert_eq!(f.first.drain(a).await.stale, 1);
    let denied = run_durable_tenant(f.first.grant(a).await, cache.get("x"))
        .await
        .unwrap_err();
    assert!(denied.is::<RegistryError>());
    run_durable_tenant(f.first.grant(b).await, cache.put("x", "B", None, TTL)).await?;
    assert!(f.first.drain(b).await.is_drained());
    Ok(())
}

#[cfg(feature = "redis")]
#[tokio::test]
#[ignore = "requires an isolated Redis via TENANCY_REDIS_URL"]
async fn res_04_redis_selected_connection_and_scoped_script() -> Result {
    use laravel::{
        config::redis::{ConnectionConfig as Endpoint, Redis},
        redis::RedisManager,
    };
    let f = Fixture::new().await;
    let mut config = Redis::default();
    config.add_connection(
        "selected",
        Endpoint::new(std::env::var("TENANCY_REDIS_URL")?),
    );
    let manager = RedisManager::new(&config);
    let conn = manager.connection("selected")?;
    let key = format!("queues:test:{}", laravel::str::uuid());
    conn.command::<()>("SET").arg(&key).arg("original").await?;
    let store = run_central(f.first.issuer.grant_central()?, async {
        assert!(Store::redis(f.first.registry.clone(), &manager, "unknown").is_err());
        Store::redis(f.first.registry.clone(), &manager, "selected")
    })
    .await??;
    isolation(&f, &store).await?;
    session_contract(&f, store.clone()).await?;
    concurrent_cache_and_sessions(&f, store).await?;
    assert_eq!(conn.command::<String>("GET").arg(&key).await?, "original");
    conn.command::<i64>("DEL").arg(&key).await?;
    Ok(())
}

#[tokio::test]
async fn res_21_locks_quotas_flags_and_reset() -> Result {
    let f = Fixture::new().await;
    let cache = memory(&f.first).await?.cache();
    for id in &f.ids {
        run_durable_tenant(f.first.grant(id).await, async {
            assert!(!cache.flag("trial").await?);
            assert_eq!(cache.remember("memo", id.as_str(), TTL).await?, id.as_str());
            assert_eq!(cache.remember("memo", "wrong", TTL).await?, id.as_str());
            cache.set_flag("trial", true).await?;
            assert!(cache.allow("api", 1, TTL).await?);
            assert!(!cache.allow("api", 1, TTL).await?);
            Ok(())
        })
        .await?;
    }
    run_durable_tenant(f.first.grant(&f.ids[0]).await, async {
        cache.reset_limit("api").await?;
        cache.set_flag("trial", false).await?;
        assert!(cache.allow("api", 1, TTL).await?);
        Ok(())
    })
    .await?;
    run_durable_tenant(f.first.grant(&f.ids[1]).await, async {
        assert!(!cache.allow("api", 1, TTL).await?);
        assert!(cache.flag("trial").await?);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn id_09_cached_domain_transfer_update_retirement() -> Result {
    let f = Fixture::new().await;
    let [a, b] = &f.ids;
    let registry = &f.second.registry;
    let host = "school.test";
    run_central(f.second.issuer.grant_central()?, async {
        let owner = registry.get(a).await?.unwrap();
        registry.replace_domains(owner.revision(), &[host]).await
    })
    .await??;
    let paths =
        ["resolver-a.sqlite", "resolver-b.sqlite"].map(|name| f.directory.path().join(name));
    let nodes = [&f.first, &f.second];
    let mut resolvers = Vec::new();
    for (node, path) in nodes.into_iter().zip(&paths) {
        std::fs::File::create_new(path)?;
        let store = sqlite(node, path, None).await?;
        resolvers.push(
            run_central(node.issuer.grant_central()?, async {
                assert!(Resolver::new(store.clone(), Duration::ZERO).is_err());
                Resolver::new(store, Duration::from_secs(1))
            })
            .await??,
        );
    }
    let read = async |index: usize| -> Result<_> {
        run_central(
            nodes[index].issuer.grant_central()?,
            resolvers[index].resolve(host),
        )
        .await?
    };
    let expiry = async |index: usize| -> Result<i64> {
        Ok(fixture_connection(&paths[index])?
            .query("SELECT json_extract(v, '$.\"school.test\"[2]') FROM tenancy_resources")
            .scalar::<i64>()
            .await?
            .unwrap())
    };
    let before = read(0).await?.unwrap();
    assert_eq!(read(1).await?.unwrap().revision(), before.revision());
    let expiries = [expiry(0).await?, expiry(1).await?];
    tokio::time::sleep(Duration::from_millis(1050)).await;
    for (index, earliest) in expiries.into_iter().enumerate() {
        assert_eq!(read(index).await?.unwrap().revision(), before.revision());
        assert!(expiry(index).await? > earliest);
    }
    f.second.rotate(a).await;
    let next = read(0).await?.unwrap();
    assert_ne!(next.revision(), before.revision());
    assert_eq!(read(1).await?.unwrap().revision(), next.revision());
    run_central(f.second.issuer.grant_central()?, async {
        registry
            .transfer_domain(
                host,
                next.revision(),
                registry.get(b).await?.unwrap().revision(),
            )
            .await
    })
    .await??;
    let transferred = read(0).await?.unwrap();
    assert_eq!(transferred.tenant_id(), b);
    assert_eq!(read(1).await?.unwrap().revision(), transferred.revision());
    run_central(
        f.second.issuer.grant_central()?,
        registry.retire(transferred.revision()),
    )
    .await??;
    for index in 0..2 {
        assert!(read(index).await?.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn id_09_unavailable_cache_denies_stale_lookup() -> Result {
    let f = Fixture::new().await;
    let store = shared(&f).await?;
    let registry = &f.first.registry;
    let host = "stale.test";
    let resolver = run_central(f.first.issuer.grant_central()?, async {
        let record = registry.get(&f.ids[0]).await?.unwrap();
        registry.replace_domains(record.revision(), &[host]).await?;
        let resolver = Resolver::new(store, TTL)?;
        assert!(resolver.resolve(host).await?.is_some());
        Ok::<_, laravel::Error>(resolver)
    })
    .await??;
    f.second.rotate(&f.ids[0]).await;
    let manager = DatabaseManager::new(&Database::default(), ".");
    manager.add_connection(
        "cut",
        ConnectionConfig::sqlite(
            SqliteOptions::new().filename(f.directory.path().join("store.sqlite")),
        ),
    );
    manager
        .connection("cut")?
        .query("DROP TABLE tenancy_resources")
        .statement()
        .await?;
    assert!(
        run_central(f.first.issuer.grant_central()?, resolver.resolve(host))
            .await?
            .is_err()
    );
    Ok(())
}

async fn login(
    f: &Fixture,
    store: Store,
    issuer: Option<&str>,
    guard: &str,
    ttl: Duration,
) -> Result<Arc<Sessions>> {
    run_central(f.first.issuer.grant_central()?, async {
        Ok(Arc::new(Sessions::new(
            store,
            Encrypter::new([42; 32], Cipher::Aes256Gcm)?,
            "__Host-tenant",
            guard,
            issuer,
            ttl,
        )?))
    })
    .await?
}
async fn issue(f: &Fixture, id: &TenantId, s: &Sessions) -> Result<String> {
    run_durable_tenant(
        f.first.grant(id).await,
        s.issue(Identity::Local { user: 7 }),
    )
    .await
}

struct Policy(bool);
impl Membership for Policy {
    async fn allows(&self, _: &Request, id: &TenantId, identity: &Identity) -> Result<bool> {
        assert_eq!(current_tenant()?, *id);
        Ok(self.0
            && matches!(
                identity,
                Identity::Local { user: 7 } | Identity::Shared { user: 7, .. }
            ))
    }
}
fn request() -> Request {
    use laravel::axum::{body::Body, http};
    Request::from_http(http::Request::new(Body::empty()))
}

async fn session_contract(f: &Fixture, store: Store) -> Result {
    let [a, b] = &f.ids;
    let s = login(f, store.clone(), None, "web", TTL).await?;
    let wrong = login(f, store, None, "api", TTL).await?;
    let token = issue(f, a, &s).await?;
    let second = issue(f, b, &s).await?;
    let request = request();
    run_durable_tenant(f.first.grant(b).await, async {
        assert!(
            s.authenticate(&token, &request, &Policy(true))
                .await
                .is_err()
        );
        s.end(&second).await
    })
    .await?;
    run_durable_tenant(f.first.grant(a).await, async {
        assert!(
            wrong
                .authenticate(&token, &request, &Policy(true))
                .await
                .is_err()
        );
        let (_, new) = s.authenticate(&token, &request, &Policy(true)).await?;
        assert_ne!(new, token);
        assert!(
            s.authenticate(&token, &request, &Policy(true))
                .await
                .is_err()
        );
        s.end(&new).await?;
        assert!(s.authenticate(&new, &request, &Policy(true)).await.is_err());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn res_10_session_stores_and_wrong_driver() -> Result {
    let f = Fixture::new().await;
    let mem = memory(&f.first).await?;
    let db = shared(&f).await?;
    session_contract(&f, mem.clone()).await?;
    session_contract(&f, db.clone()).await?;
    let one = login(&f, mem, None, "web", TTL).await?;
    let two = login(&f, db, None, "web", TTL).await?;
    let a = &f.ids[0];
    let cookie = issue(&f, a, &one).await?;
    assert!(
        run_durable_tenant(f.first.grant(a).await, two.end(&cookie))
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn id_06_cookie_is_only_a_verified_candidate() -> Result {
    let f = Fixture::new().await;
    let s = login(
        &f,
        memory(&f.first).await?,
        None,
        "web",
        Duration::from_secs(2),
    )
    .await?;
    let a = &f.ids[0];
    let cookie = issue(&f, a, &s).await?;
    assert!(s.candidate(&cookie).await.is_err());
    run_central(f.first.issuer.grant_central()?, async {
        assert_eq!(s.candidate(&cookie).await?, *a);
        assert!(s.candidate(&format!("z{cookie}")).await.is_err());
        Ok::<(), laravel::Error>(())
    })
    .await??;
    assert!(
        run_durable_tenant(
            f.first.grant(a).await,
            s.authenticate(&cookie, &request(), &Policy(false))
        )
        .await
        .is_err()
    );
    let expired = issue(&f, a, &s).await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        run_central(f.first.issuer.grant_central()?, s.candidate(&expired))
            .await?
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn res_11_local_and_shared_membership_revocation() -> Result {
    let f = Fixture::new().await;
    let s = login(&f, memory(&f.first).await?, Some("school"), "central", TTL).await?;
    let a = &f.ids[0];
    run_durable_tenant(f.first.grant(a).await, async {
        assert!(
            s.issue(Identity::Shared {
                issuer: "foreign".into(),
                user: 7
            })
            .await
            .is_err()
        );
        assert!(s.issue(Identity::Local { user: 7 }).await.is_err());
        let token = s
            .issue(Identity::Shared {
                issuer: "school".into(),
                user: 7,
            })
            .await?;
        let (_, new) = s.authenticate(&token, &request(), &Policy(true)).await?;
        assert!(
            s.authenticate(&new, &request(), &Policy(false))
                .await
                .is_err()
        );
        assert!(
            s.authenticate(&new, &request(), &Policy(true))
                .await
                .is_err()
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn feat_09_http_actor_rotation_and_logout() -> Result {
    use stero_tenancy::persistent_registry::impersonation::{ActingAs, ActorGuard, Subject};
    let f = Fixture::new().await;
    let session = run_central(f.first.issuer.grant_central()?, async {
        let registry = &f.first.registry;
        registry.install_impersonation().await?;
        let row = registry.get(&f.ids[0]).await?.unwrap();
        let who = Subject {
            owner: row.revision(),
            actor: 4,
            user: 7,
        };
        let token = registry.issue_impersonation(who, TTL, |_| true).await?;
        registry.redeem_impersonation(who, token.expose()).await
    })
    .await??;
    let cookie = session.session_cookie()?;
    assert!(cookie.is_sensitive());
    let original = cookie.to_str()?.split(';').next().unwrap();
    let guard = ActorGuard::new(f.first.registry.clone(), |request, _| {
        // Synthetic authenticated identities provided by the test harness.
        match request.header("x-fixture-actor") {
            Some("admin") => Some((4, 7)),
            Some("other") => Some((5, 7)),
            _ => None,
        }
    });
    let admission = ResolveDurableTenant::new(
        f.first.authority(),
        RotatePolicy {
            node: Arc::new(f.second),
        },
    );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools/{tenant}")
                    .middleware(admission)
                    .middleware(guard)
                    .group(|router| {
                        router.get("/actor", |request: Request| async move {
                            let who = request.extension::<ActingAs>().unwrap();
                            assert_eq!((who.actor, who.user), (4, 7));
                            if request.header("x-logout") == Some("yes") {
                                who.logout()
                            }
                            "allowed"
                        });
                    });
            });
        })
        .create();
    let send = async |id: &str, actor: &str, value: &str, logout: &str| {
        app.get(format!("/schools/{id}/actor"))
            .header("x-fixture-policy", "allow")
            .header("cookie", value)
            .header("x-fixture-actor", actor)
            .header("x-logout", logout)
            .await
    };
    send("school-b", "admin", original, "no")
        .await
        .assert_status(401);
    send("school-a", "other", original, "no")
        .await
        .assert_status(401);
    send(
        "school-a",
        "admin",
        &format!("{original}; {original}"),
        "no",
    )
    .await
    .assert_status(401);
    let response = send("school-a", "admin", original, "no").await;
    response
        .assert_ok()
        .assert_header("cache-control", "no-store");
    let rotated = response
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    send("school-a", "admin", original, "no")
        .await
        .assert_status(401);
    let logout = send("school-a", "admin", rotated, "yes").await;
    logout.assert_ok();
    assert!(logout.header("set-cookie").unwrap().contains("Max-Age=0"));
    send("school-a", "admin", rotated, "no")
        .await
        .assert_status(401);
    Ok(())
}

#[tokio::test]
async fn res_09_http_session_before_handler_and_rotation() -> Result {
    let f = Fixture::new().await;
    let sessions = login(&f, memory(&f.first).await?, None, "web", TTL).await?;
    let token = issue(&f, &f.ids[0], &sessions).await?;
    let guard = sessions.request_guard();
    let middleware = sessions.middleware(Policy(true)).protect_against_csrf();
    let admission = ResolveDurableTenant::new(
        f.first.authority(),
        RotatePolicy {
            node: Arc::new(f.second),
        },
    );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_services(move |services| {
            services.instance(guard);
        })
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools/{tenant}")
                    .middleware(admission)
                    .middleware(middleware)
                    .middleware(laravel::auth::Authenticate::via::<TenantSessionGuard>())
                    .group(|router| {
                        router.get("/records", |request: Request| async move {
                            let user = request.user::<SessionUser>().await.unwrap().unwrap();
                            assert_eq!(user.tenant(), &current_tenant().unwrap());
                            assert!(matches!(user.identity(), Identity::Local { user: 7 }));
                            assert!(matches!(
                                request.extension::<Identity>(),
                                Some(Identity::Local { user: 7 })
                            ));
                            if request.header("x-logout") == Some("true") {
                                request.extension::<SessionControl>().unwrap().logout();
                            }
                            current_tenant().unwrap().as_str().to_owned()
                        });
                    });
            });
        })
        .create();
    let cookie = format!("__Host-tenant={token}");
    let send = async |id: &str, header: &str| {
        app.get(format!("/schools/{id}/records"))
            .header("cookie", header)
            .header("x-fixture-policy", "allow")
            .await
    };
    send("school-b", &cookie).await.assert_status(401);
    send("school-a", &format!("{cookie}; {cookie}"))
        .await
        .assert_status(401);
    let response = send("school-a", &cookie).await;
    response
        .assert_ok()
        .assert_header("cache-control", "no-store");
    let fresh = response.header("set-cookie").unwrap();
    assert!(fresh.ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict"));
    send("school-a", &cookie).await.assert_status(401);
    let rotated = fresh.split(';').next().unwrap();
    let logout = app
        .get("/schools/school-a/records")
        .header("cookie", rotated)
        .header("x-fixture-policy", "allow")
        .header("x-logout", "true")
        .await;
    logout.assert_ok();
    assert!(logout.header("set-cookie").unwrap().contains("Max-Age=0"));
    send("school-a", rotated).await.assert_status(401);
    Ok(())
}

#[cfg(feature = "inertia")]
#[tokio::test]
async fn feat_16_inertia_frontend_isolates_pages_csrf_and_vite_urls() -> Result {
    use laravel::inertia::{self, props};

    struct PageDefaults;
    impl inertia::Middleware for PageDefaults {
        fn version(&self) -> Option<String> {
            Some("fixture".into())
        }
    }

    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let [a, b] = &fixture.ids;
    let manifest = serde_json::json!({"app":{"file":"assets/app-a1b2c3d4.js","isEntry":true}});
    run_central(node.issuer.grant_central()?, async {
        for (id, host) in [(a, "a.test"), (b, "b.test")] {
            let row = node.registry.get(id).await?.unwrap();
            node.registry
                .replace_domains(row.revision(), &[host])
                .await?;
        }
        assert!(
            node.registry
                .current_vite_asset(&manifest, "app")
                .await
                .is_err()
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    let sessions = login(&fixture, shared(&fixture).await?, None, "frontend", TTL).await?;
    let cookie_a = format!("__Host-tenant={}", issue(&fixture, a, &sessions).await?);
    let cookie_b = format!("__Host-tenant={}", issue(&fixture, b, &sessions).await?);
    let catalog = node.catalog(&fixture.mappings).await;
    let registry = node.registry.clone();
    let admission = ResolveDurableTenant::new(
        node.authority(),
        RotatePolicy {
            node: Arc::new(fixture.second),
        },
    );
    let writes = Arc::new(AtomicUsize::new(0));
    let handler_writes = writes.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                let writer = catalog.clone();
                router
                    .prefix("/schools/{tenant}")
                    .middleware(admission)
                    .middleware(sessions.middleware(Policy(true)).protect_against_csrf())
                    .middleware(inertia::middleware(PageDefaults))
                    .group(|router| {
                        router.get("/page", move |request: Request| {
                            let catalog = catalog.clone();
                            let registry = registry.clone();
                            let manifest = manifest.clone();
                            async move {
                                let asset = registry.current_vite_asset(&manifest, "app").await?;
                                let row = catalog.current()?.find::<Record>("records", 1).await?.unwrap();
                                let csrf = request.extension::<CsrfToken>().unwrap().as_str();
                                Ok::<_, laravel::Error>(inertia::render("School/Record", props! {
                                    marker => row.marker, asset => asset, csrf => csrf.to_owned()
                                }))
                            }
                        });
                        router.post("/update", move || {
                            let writer = writer.clone();
                            let handler_writes = handler_writes.clone();
                            async move {
                                handler_writes.fetch_add(1, Ordering::SeqCst);
                                let count = writer.current()?.update_text("records", 1, "marker", "updated").await?;
                                assert_eq!(count, 1);
                                Ok::<_, laravel::Error>("updated")
                            }
                        });
                    });
            });
        })
        .create();
    let page = async |id: &str, cookie: &str| {
        app.get(format!("/schools/{id}/page"))
            .header("x-fixture-policy", "allow")
            .header("x-inertia", "true")
            .header("x-inertia-version", "fixture")
            .header("cookie", cookie)
            .await
    };
    let submit = async |id: &str, cookie: &str, csrf: &str| {
        app.post(format!("/schools/{id}/update"))
            .header("x-fixture-policy", "allow")
            .header("x-inertia", "true")
            .header("sec-fetch-site", "same-origin")
            .header("cookie", cookie)
            .header("x-csrf-token", csrf)
            .await
    };

    page("school-b", &cookie_a).await.assert_status(401);
    let first = page("school-a", &cookie_a).await;
    let second = page("school-b", &cookie_b).await;
    for (response, marker, host) in [(&first, "A", "a.test"), (&second, "B", "b.test")] {
        response
            .assert_ok()
            .assert_header("x-inertia", "true")
            .assert_header("cache-control", "no-store")
            .assert_json_path("component", "School/Record")
            .assert_json_path("props.marker", marker)
            .assert_json_path(
                "props.asset",
                format!("https://{host}/build/assets/app-a1b2c3d4.js"),
            );
    }
    let first_data = first.json();
    let second_data = second.json();
    let first_token = first_data["props"]["csrf"].as_str().unwrap();
    let second_token = second_data["props"]["csrf"].as_str().unwrap();
    assert_ne!(first_token, second_token);
    let cookie_a = first
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let cookie_b = second
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    app.post("/schools/school-a/update")
        .header("x-fixture-policy", "allow")
        .header("x-inertia", "true")
        .header("cookie", cookie_a)
        .await
        .assert_status(403);
    submit("school-b", cookie_a, first_token)
        .await
        .assert_status(401);
    for wrong in ["", second_token] {
        submit("school-a", cookie_a, wrong)
            .await
            .assert_status(403)
            .assert_header("x-csrf-error", "token-mismatch");
    }
    submit("school-b", cookie_b, first_token)
        .await
        .assert_status(403);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    let updated = submit("school-a", cookie_a, first_token).await;
    updated.assert_ok();
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    let cookie_a = updated
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let partial = app
        .get("/schools/school-a/page")
        .header("x-fixture-policy", "allow")
        .header("x-inertia", "true")
        .header("x-inertia-version", "fixture")
        .header("x-inertia-partial-component", "School/Record")
        .header("x-inertia-partial-data", "marker")
        .header("cookie", cookie_a)
        .await;
    partial
        .assert_ok()
        .assert_json_path("props.marker", "updated");
    assert!(partial.json()["props"].get("asset").is_none());
    assert!(partial.json()["props"].get("csrf").is_none());
    page("school-b", cookie_b)
        .await
        .assert_json_path("props.marker", "B");
    Ok(())
}

#[derive(Clone)]
struct ApiUser(u64);

impl laravel::auth::Authenticatable for ApiUser {
    type Id = u64;
    fn auth_id(&self) -> u64 {
        self.0
    }
    fn auth_password(&self) -> Option<&laravel::hash::PasswordHash> {
        None
    }
    fn remember_token(&self) -> Option<&str> {
        None
    }
}

struct TenantApiGuard {
    tokens: Arc<Tokens>,
}

struct ApiMembership;
impl Membership for ApiMembership {
    async fn allows(&self, request: &Request, _: &TenantId, identity: &Identity) -> Result<bool> {
        Ok(request.header("x-member") == Some("yes")
            && matches!(identity, Identity::Local { user: 7 }))
    }
}

impl laravel::auth::RequestGuard for TenantApiGuard {
    type User = ApiUser;

    async fn user(&self, request: &mut Request) -> Result<Option<ApiUser>> {
        match self.tokens.authenticate(request, &ApiMembership).await? {
            Some(Identity::Local { user }) => Ok(Some(ApiUser(user))),
            _ => Ok(None),
        }
    }
}

#[tokio::test]
async fn feat_14_native_request_guard_checks_scope_membership_and_revocation() -> Result {
    use laravel::auth::Authenticate;
    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let [a, b] = &fixture.ids;
    let store = shared(&fixture).await?;
    let (tokens, other_issuer, other_audience, other_guard) =
        run_central(node.issuer.grant_central()?, async {
            let make =
                |issuer, audience, guard| Tokens::new(store.clone(), issuer, audience, guard, TTL);
            Ok::<_, laravel::Error>((
                Arc::new(make("school", "records", "api")?),
                make("other", "records", "api")?,
                make("school", "other", "api")?,
                make("school", "records", "other")?,
            ))
        })
        .await??;
    let issue = async |id| {
        run_durable_tenant(
            node.grant(id).await,
            tokens.issue(Identity::Local { user: 7 }),
        )
        .await
    };
    let first = issue(a).await?;
    let second = issue(b).await?;
    let make_request = || {
        let mut request = request();
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {first}").parse().unwrap());
        request
            .headers_mut()
            .insert("x-member", "yes".parse().unwrap());
        request
    };
    run_durable_tenant(node.grant(a).await, async {
        for wrong in [&other_issuer, &other_audience, &other_guard] {
            assert!(
                wrong
                    .authenticate(&make_request(), &ApiMembership)
                    .await?
                    .is_none()
            );
        }
        let mut duplicate = make_request();
        duplicate
            .headers_mut()
            .append("authorization", format!("Bearer {first}").parse().unwrap());
        assert!(
            tokens
                .authenticate(&duplicate, &ApiMembership)
                .await?
                .is_none()
        );
        Ok(())
    })
    .await?;
    let injected = tokens.clone();
    let admission = ResolveDurableTenant::new(
        node.authority(),
        RotatePolicy {
            node: Arc::new(fixture.second),
        },
    );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_services(move |services| {
            services.instance(TenantApiGuard { tokens: injected });
        })
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools/{tenant}")
                    .middleware(admission)
                    .group(|router| {
                        router
                            .get("/api", |request: Request| async move {
                                let user = request.user::<ApiUser>().await?.unwrap();
                                Ok::<_, laravel::Error>(format!(
                                    "{}:{}",
                                    current_tenant()?.as_str(),
                                    user.0
                                ))
                            })
                            .middleware(Authenticate::via::<TenantApiGuard>());
                    });
            });
        })
        .create();
    let send = async |id: &TenantId, token: &str, member: &str| {
        app.get(format!("/schools/{}/api", id.as_str()))
            .header("x-fixture-policy", "allow")
            .header("accept", "application/json")
            .header("x-member", member)
            .header("authorization", format!("Bearer {token}"))
            .await
    };
    send(a, &first, "yes")
        .await
        .assert_ok()
        .assert_see("school-a:7");
    send(b, &second, "yes")
        .await
        .assert_ok()
        .assert_see("school-b:7");
    send(b, &first, "yes").await.assert_status(401);
    send(a, &first, "no").await.assert_status(401);
    assert!(!run_durable_tenant(node.grant(b).await, tokens.revoke(&first)).await?);
    assert!(run_durable_tenant(node.grant(a).await, tokens.revoke(&first)).await?);
    send(a, &first, "yes")
        .await
        .assert_status(401)
        .assert_dont_see(&first);
    send(b, &second, "yes").await.assert_ok();
    node.rotate(b).await;
    send(b, &second, "yes").await.assert_status(401);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn feat_15_roles_and_media_acl_isolate_overlapping_ids_and_observe_changes() -> Result {
    let fixture = Fixture::new().await;
    let file = fixture.directory.path().join("permissions.sqlite");
    std::fs::File::create_new(&file)?;
    let root = tempfile::tempdir()?;
    let roles: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        [("reader".into(), ["read".into()].into())].into();
    let setup = async |node: &Node| -> Result<_> {
        let store = sqlite(node, &file, None).await?;
        run_central(node.issuer.grant_central()?, async {
            let permissions = Arc::new(Permissions::new(store, "documents", roles.clone())?);
            let disk = Arc::new(Disk::new(
                node.registry.clone(),
                root.path(),
                "documents",
                "private",
            )?);
            let media = Media::new(permissions.clone(), disk.clone())?;
            Ok((permissions, disk, media))
        })
        .await?
    };
    let first = &fixture.first;
    let second = &fixture.second;
    let [a, b] = &fixture.ids;
    let (permissions, disk, media) = setup(first).await?;
    let (peer_permissions, _, peer_media) = setup(second).await?;
    assert!(
        permissions
            .assign(&Identity::Local { user: 7 }, &["reader"])
            .await
            .is_err()
    );
    let user = Identity::Local { user: 7 };
    let shared = Identity::Shared {
        issuer: "school".into(),
        user: 7,
    };
    for (id, marker) in [(a, b"A"), (b, b"B")] {
        run_durable_tenant(first.grant(id).await, async {
            disk.put("same.txt", marker.as_slice()).await?;
            let mut output = Vec::new();
            assert!(media.stream(&user, "same.txt", &mut output).await.is_err());
            assert!(output.is_empty());
            permissions.assign(&user, &["reader"]).await?;
            media.set_acl("same.txt", Some("read")).await?;
            assert!(
                media
                    .stream(&shared, "same.txt", &mut output)
                    .await
                    .is_err()
            );
            assert!(output.is_empty());
            assert_eq!(media.stream(&user, "same.txt", &mut output).await?, 1);
            assert_eq!(&output, marker);
            Ok(())
        })
        .await?;
    }
    run_durable_tenant(second.grant(a).await, async {
        assert!(peer_permissions.allows(&user, "read").await?);
        Ok(())
    })
    .await?;
    run_durable_tenant(first.grant(a).await, permissions.assign(&user, &[])).await?;
    run_durable_tenant(second.grant(a).await, async {
        assert!(!peer_permissions.allows(&user, "read").await?);
        let mut output = Vec::new();
        assert!(
            peer_media
                .stream(&user, "same.txt", &mut output)
                .await
                .is_err()
        );
        assert!(output.is_empty());
        Ok(())
    })
    .await?;
    run_durable_tenant(first.grant(a).await, async {
        permissions.assign(&user, &["reader"]).await?;
        media.set_acl("same.txt", None).await
    })
    .await?;
    run_durable_tenant(second.grant(a).await, async {
        assert!(peer_permissions.allows(&user, "read").await?);
        let mut output = Vec::new();
        assert!(
            peer_media
                .stream(&user, "same.txt", &mut output)
                .await
                .is_err()
        );
        assert!(output.is_empty());
        Ok(())
    })
    .await?;
    run_durable_tenant(second.grant(b).await, async {
        let mut output = Vec::new();
        assert!(peer_permissions.allows(&user, "read").await?);
        peer_media.stream(&user, "same.txt", &mut output).await?;
        assert_eq!(output, b"B");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn feat_17_admin_routes_separate_tenant_data_and_central_actions() -> Result {
    use laravel::http::{Response, StatusCode};

    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let [a, b] = &fixture.ids;
    let store = shared(&fixture).await?;
    let permissions = run_central(node.issuer.grant_central()?, async {
        Permissions::new(
            store.clone(),
            "admin",
            [
                ("editor".into(), ["view".into(), "edit".into()].into()),
                ("viewer".into(), ["view".into()].into()),
            ]
            .into(),
        )
        .map(Arc::new)
    })
    .await??;
    assert!(permissions.require_permission("unknown").is_err());
    let identity = Identity::Local { user: 7 };
    for (id, role) in [(a, "editor"), (b, "viewer")] {
        run_durable_tenant(node.grant(id).await, permissions.assign(&identity, &[role])).await?;
    }
    let sessions = login(&fixture, store, None, "admin", TTL).await?;
    let cookie_a = format!("__Host-tenant={}", issue(&fixture, a, &sessions).await?);
    let cookie_b = format!("__Host-tenant={}", issue(&fixture, b, &sessions).await?);
    let tenant_auth = ResolveDurableTenant::new(
        node.authority(),
        RotatePolicy {
            node: Arc::new(fixture.second),
        },
    );
    let catalog = node.catalog(&fixture.mappings).await;
    let view = permissions.require_permission("view")?;
    let edit = permissions.require_permission("edit")?;
    let writes = Arc::new(AtomicUsize::new(0));
    let tenant_writes = writes.clone();
    let central_authority = node.issuer.clone();
    let registry = node.registry.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                let writer = catalog.clone();
                router
                    .prefix("/schools/{tenant}/admin")
                    .middleware(tenant_auth)
                    .middleware(sessions.middleware(Policy(true)).protect_against_csrf())
                    .group(|router| {
                        router
                            .get("/record", move |request: Request| {
                                let catalog = catalog.clone();
                                async move {
                                    let row = catalog
                                        .current()?
                                        .find::<Record>("records", 1)
                                        .await?
                                        .unwrap();
                                    let csrf = request.extension::<CsrfToken>().unwrap().as_str();
                                    Ok::<_, laravel::Error>(
                                        serde_json::json!({"marker":row.marker,"csrf":csrf})
                                            .to_string(),
                                    )
                                }
                            })
                            .middleware(view);
                        router
                            .post("/record", move || {
                                let writer = writer.clone();
                                let tenant_writes = tenant_writes.clone();
                                async move {
                                    writer
                                        .current()?
                                        .update_text("records", 1, "marker", "edited")
                                        .await?;
                                    tenant_writes.fetch_add(1, Ordering::SeqCst);
                                    Ok::<_, laravel::Error>("edited")
                                }
                            })
                            .middleware(edit);
                    });
                router.post("/operator/tenants", move |request: Request| {
                    let registry = registry.clone();
                    let issuer = central_authority.clone();
                    async move {
                        // Synthetic operator credential. The tenant cookie is
                        // irrelevant to the actual operator policy.
                        if request.header("x-fixture-operator") != Some("approved") {
                            return Ok::<_, laravel::Error>(Response::new(StatusCode::FORBIDDEN));
                        }
                        run_central(issuer.grant_central()?, async {
                            registry
                                .create(&"central-created".parse()?, &TenantMetadata::default())
                                .await
                        })
                        .await??;
                        Ok(Response::new(StatusCode::CREATED))
                    }
                });
            });
        })
        .create();

    let read = async |id: &str, cookie: &str| {
        app.get(format!("/schools/{id}/admin/record"))
            .header("x-fixture-policy", "allow")
            .header("cookie", cookie)
            .await
    };
    let write = async |id: &str, cookie: &str, token: &str| {
        app.post(format!("/schools/{id}/admin/record"))
            .header("x-fixture-policy", "allow")
            .header("cookie", cookie)
            .header("x-csrf-token", token)
            .await
    };
    read("school-b", &cookie_a)
        .await
        .assert_status(401)
        .assert_dont_see("\"marker\":\"B\"");
    let a_page = read("school-a", &cookie_a).await;
    let b_page = read("school-b", &cookie_b).await;
    a_page.assert_ok().assert_json_path("marker", "A");
    b_page.assert_ok().assert_json_path("marker", "B");
    let a_cookie = admin_cookie(&a_page);
    let b_cookie = admin_cookie(&b_page);
    let a_data = a_page.json();
    let b_data = b_page.json();
    let a_csrf = a_data["csrf"].as_str().unwrap();
    let b_csrf = b_data["csrf"].as_str().unwrap();
    write("school-b", a_cookie, a_csrf).await.assert_status(401);
    let b_denied = write("school-b", b_cookie, b_csrf).await;
    b_denied.assert_status(403);
    app.post("/operator/tenants")
        .header("cookie", a_cookie)
        .header("x-csrf-token", a_csrf)
        .await
        .assert_status(403);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    run_central(node.issuer.grant_central()?, async {
        assert!(
            node.registry
                .get(&"central-created".parse()?)
                .await?
                .is_none()
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    let a_edited = write("school-a", a_cookie, a_csrf).await;
    a_edited.assert_ok();
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    read("school-a", admin_cookie(&a_edited))
        .await
        .assert_json_path("marker", "edited");
    read("school-b", admin_cookie(&b_denied))
        .await
        .assert_json_path("marker", "B");
    app.post("/operator/tenants")
        .header("x-fixture-operator", "approved")
        .await
        .assert_status(201);
    run_central(node.issuer.grant_central()?, async {
        assert!(
            node.registry
                .get(&"central-created".parse()?)
                .await?
                .is_some()
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

fn admin_cookie(response: &laravel::testing::TestResponse) -> &str {
    response
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn native_upload_uses_server_filename_and_tenant_directory() -> Result {
    use laravel::http::{UploadedFile, client::Attachment};
    use laravel::validation::{Valid, Validate};

    #[derive(serde::Deserialize, Validate)]
    #[validate(anyone)]
    struct Form {
        #[validate(required, max_kilobytes(1))]
        file: UploadedFile,
    }

    let f = Fixture::new().await;
    let root = tempfile::tempdir()?;
    let disk = Arc::new(
        run_central(f.first.issuer.grant_central()?, async {
            Disk::new(f.first.registry.clone(), root.path(), "private", "school")
        })
        .await??,
    );
    let admission = ResolveDurableTenant::new(
        f.first.authority(),
        RotatePolicy {
            node: Arc::new(f.second),
        },
    );
    let writer = disk.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .post(
                        "/schools/{tenant}/upload",
                        move |Valid(form): Valid<Form>| {
                            let disk = writer.clone();
                            async move {
                                assert!(disk.put_file_as("../bad", &form.file, 12).await.is_err());
                                disk.put_file_as("safe.txt", &form.file, 12).await?;
                                assert!(disk.put_file_as("safe.txt", &form.file, 1).await.is_err());
                                Ok::<_, laravel::Error>("stored")
                            }
                        },
                    )
                    .middleware(admission);
            });
        })
        .create();
    for id in &f.ids {
        app.post(format!("/schools/{}/upload", id.as_str()))
            .header("x-fixture-policy", "allow")
            .attach(
                "file",
                Attachment::from_data(id.as_str().as_bytes().to_vec(), "client.txt"),
            )
            .await
            .assert_ok();
    }
    for id in &f.ids {
        run_durable_tenant(f.first.grant(id).await, async {
            assert_eq!(disk.list().await?, ["safe.txt"]);
            assert!(disk.get_with_limit("safe.txt", 2).await.is_err());
            assert_eq!(
                disk.get_with_limit("safe.txt", 12).await?.as_ref(),
                id.as_str().as_bytes()
            );
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn res_05_storage_root_streams_and_traversal() -> Result {
    let f = Fixture::new().await;
    let root = tempfile::tempdir()?;
    let disk = run_central(f.first.issuer.grant_central()?, async {
        let disk = Disk::new(f.first.registry.clone(), root.path(), "private", "school")?;
        assert!(Disk::new(f.first.registry.clone(), root.path(), "other", "school").is_err());
        Ok::<_, laravel::Error>(disk)
    })
    .await??;
    assert!(disk.list().await.is_err());
    for id in &f.ids {
        run_durable_tenant(f.first.grant(id).await, async {
            assert!(disk.list().await?.is_empty());
            disk.put("same.txt", id.as_str().as_bytes()).await?;
            disk.copy("same.txt", "copy").await?;
            disk.rename("copy", "moved").await?;
            disk.delete("same.txt").await?;
            assert_eq!(disk.list().await?, ["moved"]);
            for name in ["../outside", "/abs", "..", "a/b", "%2e%2e%2fsecret", "a\\b"] {
                assert!(disk.put(name, &b"bad"[..]).await.is_err());
            }
            Ok(())
        })
        .await?;
    }
    for id in &f.ids {
        run_durable_tenant(f.first.grant(id).await, async {
            let mut output = vec![];
            disk.stream("moved", &mut output).await?;
            assert_eq!(output, id.as_str().as_bytes());
            Ok(())
        })
        .await?;
    }
    let outside = f.directory.path().join("outside");
    std::fs::write(&outside, "unchanged")?;
    for entry in root.path().join("school").read_dir()? {
        std::os::unix::fs::symlink(&outside, entry?.path().join("objects/link"))?;
    }
    run_durable_tenant(f.first.grant(&f.ids[0]).await, async {
        assert!(disk.stream("link", std::io::sink()).await.is_err());
        assert!(disk.put("link", &b"bad"[..]).await.is_err());
        assert_eq!(std::fs::read_to_string(outside)?, "unchanged");
        Ok(())
    })
    .await
}

async fn context(f: &Fixture, events: Arc<Mutex<Vec<LogEvent>>>) -> Result<Context> {
    let profiles: HashMap<_, _> = f
        .ids
        .iter()
        .zip(["en", "fr"])
        .map(|(id, locale)| {
            (
                id.clone(),
                Preferences {
                    locale: locale.into(),
                    timezone: "Africa/Accra".into(),
                    profile: "school".into(),
                },
            )
        })
        .collect();
    run_central(f.first.issuer.grant_central()?, async {
        Context::new(f.first.registry.clone(), profiles, move |event| {
            events.lock().unwrap().push(event)
        })
    })
    .await?
}

#[tokio::test]
async fn res_12_typed_preferences_interleaved_and_failed_scopes() -> Result {
    let f = Fixture::new().await;
    let ctx = context(&f, Arc::default()).await?;
    for bad in [
        r#"{"locale":"en","timezone":"UTC","profile":"x","database":"central"}"#,
        r#"{"locale":5,"timezone":"UTC","profile":"x"}"#,
    ] {
        assert!(serde_json::from_str::<Preferences>(bad).is_err());
    }
    let [a, b] = &f.ids;
    let (left, right) = tokio::join!(
        run_durable_tenant(f.first.grant(a).await, async {
            assert_eq!(ctx.preferences().await?.locale, "en");
            Err::<(), _>(std::io::Error::other("failure").into())
        }),
        run_durable_tenant(f.first.grant(b).await, ctx.preferences())
    );
    assert!(left.is_err());
    assert_eq!(right?.locale, "fr");
    assert!(ctx.preferences().await.is_err());
    assert!(
        run_central(f.first.issuer.grant_central()?, ctx.preferences())
            .await?
            .is_err()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn res_18_concurrent_log_tags_and_cache_isolation() -> Result {
    let f = Fixture::new().await;
    let events = Arc::default();
    let ctx = Arc::new(context(&f, Arc::clone(&events)).await?);
    let cache = memory(&f.first).await?.cache();
    let [a, b] = &f.ids;
    #[cfg(unix)]
    let disk = Arc::new(
        run_central(f.first.issuer.grant_central()?, async {
            let root = f.directory.path().join("objects");
            std::fs::create_dir(&root)?;
            Disk::new(
                f.first.registry.clone(),
                &root.canonicalize()?,
                "local",
                "private",
            )
        })
        .await??,
    );
    for id in &f.ids {
        run_durable_tenant(f.first.grant(id).await, async {
            cache.put("same", id.as_str(), None, TTL).await?;
            #[cfg(unix)]
            disk.put("same.txt", id.as_str().as_bytes()).await?;
            Ok(())
        })
        .await?;
    }
    let mut jobs = tokio::task::JoinSet::new();
    let start = Arc::new(tokio::sync::Barrier::new(1001));
    for n in 0..1000 {
        let ctx = ctx.clone();
        let cache = cache.clone();
        #[cfg(unix)]
        let disk = disk.clone();
        let start = start.clone();
        let id = f.ids[n % 2].clone();
        let grant = f.first.grant(&id).await;
        jobs.spawn(async move {
            start.wait().await;
            run_durable_tenant(grant, async {
                let outcome = if n % 2 == 0 {
                    Outcome::Success
                } else {
                    Outcome::Failed
                };
                let (log, read) = tokio::join!(ctx.log(Channel::Http, outcome), cache.get("same"));
                log?;
                assert_eq!(read?.as_deref(), Some(id.as_str()));
                let preferences = ctx.preferences().await?;
                assert_eq!(preferences.locale, if n % 2 == 0 { "en" } else { "fr" });
                #[cfg(unix)]
                {
                    let mut bytes = Vec::new();
                    disk.stream("same.txt", &mut bytes).await?;
                    assert_eq!(bytes, id.as_str().as_bytes());
                }
                Ok(())
            })
            .await
        });
    }
    start.wait().await;
    while let Some(job) = jobs.join_next().await {
        job??;
    }
    assert!(ctx.log(Channel::Worker, Outcome::Failed).await.is_err());
    let grant = f.first.grant(a).await;
    run_central(f.first.issuer.grant_central()?, async {
        ctx.log_central(Channel::Http, Outcome::Success)?;
        run_durable_tenant(grant, ctx.log(Channel::Worker, Outcome::Denied)).await?;
        ctx.log_central(Channel::Storage, Outcome::Failed)
    })
    .await??;
    let entries = events.lock().unwrap();
    assert_eq!(entries.len(), 1003);
    let tag = |id| Some(f.first.issuer.audit_tag(id));
    for event in &entries[..1000] {
        assert_eq!(
            event.tenant_tag,
            if event.outcome == Outcome::Success {
                tag(a)
            } else {
                tag(b)
            }
        );
    }
    assert_eq!(entries[1000].tenant_tag, None);
    assert_eq!(entries[1001].tenant_tag, tag(a));
    assert_eq!(entries[1002].tenant_tag, None);
    let json = serde_json::to_string(&*entries)?;
    assert!(!json.contains("school-"));
    Ok(())
}

async fn concurrent_cache_and_sessions(f: &Fixture, store: Store) -> Result {
    let cache = store.cache();
    let sessions = Arc::new(login(f, store, None, "concurrent", TTL).await?);
    let mut cookies = Vec::new();
    for id in &f.ids {
        run_durable_tenant(
            f.first.grant(id).await,
            cache.put("stress", id.as_str(), None, TTL),
        )
        .await?;
    }
    for n in 0..1000 {
        cookies.push(issue(f, &f.ids[n % 2], &sessions).await?);
    }

    let mut jobs = tokio::task::JoinSet::new();
    let start = Arc::new(tokio::sync::Barrier::new(cookies.len() + 1));
    // Bound concurrent writers to the deliberately single-key session map.
    let writers = Arc::new(tokio::sync::Semaphore::new(8));
    for (n, cookie) in cookies.into_iter().enumerate() {
        let id = f.ids[n % 2].clone();
        let grant = f.first.grant(&id).await;
        let (cache, sessions, start, writers) = (
            cache.clone(),
            sessions.clone(),
            start.clone(),
            writers.clone(),
        );
        jobs.spawn(async move {
            start.wait().await;
            run_durable_tenant(grant, async {
                let request = request();
                let rotate = async {
                    let _permit = writers.acquire().await?;
                    sessions
                        .authenticate(&cookie, &request, &Policy(true))
                        .await
                };
                let (cached, session) = tokio::join!(cache.get("stress"), rotate);
                assert_eq!(cached?.as_deref(), Some(id.as_str()));
                assert!(matches!(session?.0, Identity::Local { user: 7 }));
                Ok(())
            })
            .await
        });
    }
    start.wait().await;
    while let Some(job) = jobs.join_next().await {
        job??;
    }
    for id in &f.ids {
        assert!(f.first.drain(id).await.is_drained());
    }
    Ok(())
}
