use super::*;

#[tokio::test]
async fn feat_05_feat_06_feat_07_reconcile_custom_pivot() -> laravel::Result<()> {
    use rust_tenancy_lab::persistent_registry::sync::{Change, GlobalId, Mutation, Schema};
    let f = Fixture::new().await;
    for (_, _, path) in &f.mappings {
        let conn = fixture_connection(path)?;
        conn.query("CREATE TABLE school_members(id INTEGER PRIMARY KEY, global_key TEXT UNIQUE NOT NULL, version INTEGER NOT NULL, body TEXT NOT NULL)").statement().await?;
        conn.close().await;
    }
    let catalog = f.first.catalog(&f.mappings).await;
    let r = &f.first.registry;
    let key = GlobalId::new("member", 8)?;
    let schema = Schema {
        create: &["name"],
        update: &["name"],
    };
    let (row, first) = run_central(f.first.issuer.grant_central()?, async {
        r.install_sync().await?;
        let row = r.get(&f.ids[0]).await?.unwrap();
        let change = Change::Create([("name".to_owned(), "first".to_owned())].into());
        r.propagate(
            &schema,
            Mutation {
                key,
                source: None,
                expected: 0,
                change,
            },
            |_| true,
        )
        .await?;
        r.propagate(
            &schema,
            Mutation {
                key,
                source: None,
                expected: 1,
                change: Change::Attach(row.revision(), 9),
            },
            |_| true,
        )
        .await?;
        assert!(
            r.reconcile_sync(key, row.revision(), |_, _| false)
                .await
                .is_err()
        );
        let event = r
            .reconcile_sync(key, row.revision(), |_, _| true)
            .await?
            .unwrap();
        Ok::<_, laravel::Error>((row, event))
    })
    .await??;
    let apply =
        async |id: &TenantId,
               kind,
               event: &rust_tenancy_lab::persistent_registry::sync::Delivery| {
            run_durable_tenant(f.first.grant(id).await, async {
                catalog
                    .current()?
                    .apply_projection("school_members", kind, event)
                    .await
            })
            .await
        };
    assert!(apply(&f.ids[1], key, &first).await.is_err());
    assert!(
        apply(&f.ids[0], GlobalId::new("group", 8)?, &first)
            .await
            .is_err()
    );
    assert!(apply(&f.ids[0], key, &first).await?);
    // Interrupt after the physical commit but before central acknowledgement.
    let retry = run_central(
        f.first.issuer.grant_central()?,
        r.reconcile_sync(key, row.revision(), |_, _| true),
    )
    .await??
    .unwrap();
    assert!(!apply(&f.ids[0], key, &retry).await?);
    let unrelated = fixture_connection(&f.mappings[1].2)?;
    unrelated
        .query("INSERT INTO school_members VALUES (9,'member:8',1,'unrelated')")
        .statement()
        .await?;
    let replica = fixture_connection(&f.mappings[0].2)?;
    for (expected, change, state) in [
        (2, Change::Delete, "deleted"),
        (3, Change::Restore, "active"),
        (4, Change::Delete, "deleted"),
        (5, Change::ForceDelete, "purged"),
    ] {
        let event = run_central(f.first.issuer.grant_central()?, async {
            r.acknowledge_sync(key, row.revision(), expected).await?;
            r.propagate(
                &schema,
                Mutation {
                    key,
                    source: None,
                    expected,
                    change,
                },
                |_| true,
            )
            .await?;
            r.reconcile_sync(key, row.revision(), |_, _| true).await
        })
        .await??
        .unwrap();
        assert!(apply(&f.ids[0], key, &event).await?);
        assert!(!apply(&f.ids[0], key, &event).await?);
        assert!(apply(&f.ids[0], key, &first).await.is_err());
        let body = replica
            .query("SELECT body FROM school_members WHERE id=9 AND version=?")
            .bind(expected + 1)
            .scalar::<String>()
            .await?
            .unwrap();
        let (stored_state, fields): (String, serde_json::Value) = serde_json::from_str(&body)?;
        assert_eq!(stored_state, state);
        if state == "purged" {
            assert_eq!(fields, serde_json::json!({}));
        } else {
            assert_eq!(fields["name"], "first");
        }
        assert_eq!(
            unrelated
                .query("SELECT body FROM school_members WHERE id=9 AND version=1")
                .scalar::<String>()
                .await?
                .as_deref(),
            Some("unrelated")
        );
    }
    replica.close().await;
    unrelated.close().await;
    run_central(f.first.issuer.grant_central()?, async {
        r.acknowledge_sync(key, row.revision(), 6).await?;
        assert!(
            r.reconcile_sync(key, row.revision(), |_, _| true)
                .await?
                .is_none()
        );
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn res_19_physical_index_isolation() -> laravel::Result<()> {
    let f = Fixture::new().await;
    for (_, _, path) in &f.mappings {
        let conn = fixture_connection(path)?;
        conn.query("CREATE TABLE search_library(id INTEGER PRIMARY KEY, body TEXT NOT NULL)")
            .statement()
            .await?;
        conn.close().await;
    }
    let catalog = f.first.catalog(&f.mappings).await;
    let first = run_durable_tenant(f.first.grant(&f.ids[0]).await, async {
        assert!(catalog.search_index("../other").is_err());
        let index = catalog.search_index("library")?;
        index.index(1, "Alpha").await?;
        assert!(index.search("%").await.is_err());
        assert_eq!(index.search("Alpha").await?, [1]);
        Ok(index)
    })
    .await?;
    run_durable_tenant(f.first.grant(&f.ids[1]).await, async {
        assert!(first.search("Alpha").await.is_err());
        let index = catalog.search_index("library")?;
        index.index(1, "Beta").await?;
        index.index(1, "Gamma").await?;
        assert!(index.search("Alpha").await?.is_empty());
        assert_eq!(index.search("Gamma").await?, [1]);
        assert!(index.remove(1).await?);
        assert!(index.search("Gamma").await?.is_empty());
        Ok(())
    })
    .await?;
    run_durable_tenant(f.first.grant(&f.ids[0]).await, async {
        assert_eq!(catalog.search_index("library")?.search("Alpha").await?, [1]);
        Ok(())
    })
    .await
}
use laravel::config::{broadcasting::Reverb, mail::Resend};
use rust_tenancy_lab::resources::Delivery;
use std::{
    io::{Read, Write},
    net::TcpListener,
    time::Duration,
};

async fn routes(f: &Fixture) -> laravel::Result<Delivery> {
    let n = &f.first;
    run_central(n.issuer.grant_central()?, async {
        let mut entries = Vec::new();
        for (id, name) in f.ids.iter().zip(["one", "two"]) {
            let rev = n.registry.get(id).await?.unwrap().revision().clone();
            entries.push((rev, name.into(), format!("{name}@example.test")));
        }
        Delivery::new(n.registry.clone(), entries)
    })
    .await?
}

#[tokio::test]
async fn res_17_native_authorization_uses_fixed_connection() -> laravel::Result<()> {
    let f = Fixture::new().await;
    let service = Arc::new(routes(&f).await?);
    let row = run_central(
        f.first.issuer.grant_central()?,
        f.first.registry.get(&f.ids[0]),
    )
    .await??
    .unwrap();
    let channels = service.subscription_channels(row.revision(), "news", |req, _, _| {
        (req.header("x-fixture-membership") == Some("valid")).then_some(42)
    })?;
    let admission = ResolveDurableTenant::new(
        f.first.authority(),
        RotatePolicy {
            node: Arc::new(f.second),
        },
    );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(|config, _| {
            config
                .broadcasting
                .add_connection("one", Reverb::new("one", "key-one", "secret-one"));
        })
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools/{tenant}")
                    .middleware(admission)
                    .group(move |router| {
                        router.post("/auth", channels);
                    });
            });
        })
        .create();
    let key = f.ids[0]
        .canonical_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let wire = format!("presence-tenant.{key}.1.news");
    let send = async |school: &str, channel: &str, membership: &str| {
        app.post(format!("/schools/{school}/auth")).header("x-fixture-policy","allow").header("x-fixture-membership",membership)
            .json(serde_json::json!({"socket_id":"123.456","channel_name":channel,"connection":"other"})).await
    };
    send("school-a", &wire, "valid")
        .await
        .assert_ok()
        .assert_see("key-one:")
        .assert_see(&format!("{key}.1.42"));
    send("school-a", &wire.replace("presence-", "private-"), "valid")
        .await
        .assert_ok()
        .assert_see("key-one:");
    send("school-b", &wire, "valid").await.assert_status(403);
    send("school-a", &wire, "invalid").await.assert_status(403);
    send("school-a", &format!("{wire}2"), "valid")
        .await
        .assert_status(403);
    Ok(())
}

#[tokio::test]
async fn res_17_subscription_membership() -> laravel::Result<()> {
    let f = Fixture::new().await;
    let routes = routes(&f).await?;
    let [a, b] = &f.ids;
    let key = a
        .canonical_bytes()
        .iter()
        .map(|c| format!("{c:02x}"))
        .collect::<Vec<_>>()
        .join("");
    let wire = format!("presence-tenant.{key}.1.news");
    for id in &f.ids {
        run_durable_tenant(f.first.grant(id).await, async {
            assert!(
                routes
                    .subscribe("news", &wire, true, |_, _| None)
                    .await
                    .is_err()
            );
            assert!(
                routes
                    .subscribe("*", &wire, true, |_, _| Some(7))
                    .await
                    .is_err()
            );
            assert!(
                routes
                    .subscribe("news", &wire, false, |_, _| Some(7))
                    .await
                    .is_err()
            );
            let result = routes.subscribe("news", &wire, true, |_, _| Some(7)).await;
            if id == b {
                assert!(result.is_err())
            } else {
                assert_eq!(result?, format!("{key}.1.7"))
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum Receiver {
    Accept,
    Close,
    Timeout,
}

pub(super) fn capture(listener: TcpListener, receiver: Receiver) -> Vec<String> {
    let mut requests = Vec::new();
    let count = if matches!(receiver, Receiver::Accept) {
        2
    } else {
        1
    };
    for stream in listener.incoming().take(count) {
        let mut stream = stream.unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut data = Vec::new();
        let mut buf = [0; 4096];
        loop {
            let n = stream.read(&mut buf).unwrap();
            assert_ne!(n, 0);
            data.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&data);
            if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                let len = headers
                    .lines()
                    .find_map(|line| {
                        line.to_lowercase()
                            .strip_prefix("content-length: ")?
                            .parse::<usize>()
                            .ok()
                    })
                    .unwrap();
                if body.len() >= len {
                    break;
                }
            }
        }
        requests.push(String::from_utf8(data).unwrap());
        if matches!(receiver, Receiver::Timeout) {
            // No response before the native mailer's deadline.
            std::thread::sleep(Duration::from_secs(3));
        }
        if !matches!(receiver, Receiver::Accept) {
            continue;
        }
        let body = r#"{"id":"synthetic"}"#;
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
    }
    requests
}

async fn exercise(mail: bool) -> laravel::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let server = std::thread::spawn(move || capture(listener, Receiver::Accept));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(move |cfg, _| {
            for name in ["one", "two"] {
                cfg.mail.add_mailer(
                    name,
                    Resend::new(format!("mail-{name}")).endpoint(&endpoint),
                );
                cfg.broadcasting.add_connection(
                    name,
                    Reverb::new(name, format!("key-{name}"), format!("secret-{name}"))
                        .endpoint(&endpoint),
                );
            }
        })
        .create();
    let f = Fixture::new().await;
    let routes = routes(&f).await?;
    app.scope(async || -> laravel::Result<()> {
        let send = async |id: &TenantId| {
            run_durable_tenant(f.first.grant(id).await, async {
                if mail {
                    routes.mail("reader@example.test", id.as_str()).await
                } else {
                    assert!(routes.publish("news", 1, |_, _| false).await.is_err());
                    routes
                        .publish("news", if id == &f.ids[0] { 1 } else { 2 }, |_, _| true)
                        .await
                }
            })
            .await
        };
        tokio::try_join!(send(&f.ids[0]), send(&f.ids[1]))?;
        Ok(())
    })
    .await?;
    let captured = server.join().unwrap();
    for (name, id, index) in [("one", "school-a", 1), ("two", "school-b", 2)] {
        if mail {
            assert!(
                captured
                    .iter()
                    .any(|s| s.contains(&format!("Bearer mail-{name}"))
                        && s.contains(&format!("{name}@example.test"))
                        && s.contains(id))
            );
        } else {
            assert!(
                captured
                    .iter()
                    .any(|s| s.contains(&format!("/apps/{name}/events"))
                        && s.contains(&format!("auth_key=key-{name}"))
                        && s.contains(&format!("id\\\":{index}")))
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn res_13_http_isolated_mailers() -> laravel::Result<()> {
    let f = Fixture::new().await;
    let delivery = Arc::new(routes(&f).await?);
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let server = std::thread::spawn(move || capture(listener, Receiver::Accept));
    let admission = ResolveDurableTenant::new(
        f.first.authority(),
        RotatePolicy {
            node: Arc::new(f.second),
        },
    );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(move |config, _| {
            for name in ["one", "two"] {
                config.mail.add_mailer(
                    name,
                    Resend::new(format!("mail-{name}")).endpoint(&endpoint),
                );
            }
        })
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools/{tenant}")
                    .middleware(admission)
                    .group(move |router| {
                        router.post("/notice", move || {
                            let delivery = delivery.clone();
                            async move {
                                let id = current_tenant().unwrap();
                                delivery
                                    .mail("reader@example.test", id.as_str())
                                    .await
                                    .unwrap();
                                "sent"
                            }
                        });
                    });
            });
        })
        .create();
    let send = async |id: &str| {
        app.post(format!("/schools/{id}/notice"))
            .header("x-fixture-policy", "allow")
            .await
    };
    let (a, b) = tokio::join!(send("school-a"), send("school-b"));
    a.assert_ok();
    b.assert_ok();
    let captured = server.join().unwrap();
    for (name, tenant, other) in [("one", "school-a", "two"), ("two", "school-b", "one")] {
        assert!(captured.iter().any(|request| request.contains(tenant)
            && request.contains(&format!("Bearer mail-{name}"))
            && request.contains(&format!("{name}@example.test"))
            && !request.contains(&format!("mail-{other}"))));
    }
    Ok(())
}

#[tokio::test]
async fn res_13_native_mail() -> laravel::Result<()> {
    exercise(true).await
}
#[tokio::test]
async fn res_16_native_broadcast() -> laravel::Result<()> {
    exercise(false).await
}

#[tokio::test]
async fn res_13_res_16_unacknowledged_transport_keeps_lease() -> laravel::Result<()> {
    for mail in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        let server = std::thread::spawn(move || capture(listener, Receiver::Close));
        let app = Application::configure()
            .replace_env(Env::default())
            .with_config(move |cfg, _| {
                cfg.mail
                    .add_mailer("one", Resend::new("mail-one").endpoint(&endpoint));
                cfg.broadcasting.add_connection(
                    "one",
                    Reverb::new("one", "key-one", "secret-one").endpoint(&endpoint),
                );
            })
            .create();
        let f = Fixture::new().await;
        let routes = routes(&f).await?;
        let id = &f.ids[0];
        let result = app
            .scope(async || {
                run_durable_tenant(f.first.grant(id).await, async {
                    if mail {
                        routes.mail("reader@example.test", "fixture").await
                    } else {
                        assert!(routes.publish("news", 1, |_, _| false).await.is_err());
                        routes.publish("news", 1, |_, _| true).await
                    }
                })
                .await
            })
            .await;
        assert!(result.is_err());
        assert_eq!(f.first.drain(id).await.operations, 1);
        assert_eq!(server.join().unwrap().len(), 1);
    }
    Ok(())
}
