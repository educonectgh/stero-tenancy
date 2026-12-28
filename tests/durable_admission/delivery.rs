use super::*;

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

fn capture(listener: TcpListener, count: usize, reply: bool) -> Vec<String> {
    let mut requests = Vec::new();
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
        if !reply {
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
    let server = std::thread::spawn(move || capture(listener, 2, true));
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
        let server = std::thread::spawn(move || capture(listener, 1, false));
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
