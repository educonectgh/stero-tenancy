use super::*;
use stero_tenancy::lifecycle::{Event as Lifecycle, Pipeline};
use stero_tenancy::resources::{Channel, Context, Outcome as LogOutcome};

#[derive(Default)]
struct Calls {
    ready: AtomicUsize,
    failed: AtomicUsize,
    attempts: AtomicUsize,
    started: Mutex<Vec<TenantId>>,
    activated: Mutex<Vec<TenantId>>,
    central: AtomicUsize,
    logged: AtomicUsize,
}

async fn worker(
    node: &Node,
    path: &Path,
    file: &Path,
    calls: Arc<Calls>,
) -> laravel::Result<(Application, Arc<IdQueue>)> {
    let mut queue = service(node, QueueKeys::new("active".into(), queue_key(3))?)?;
    let events = calls.clone();
    let plan = Pipeline::new(node.issuer.verifier(), vec![])?.listen(move |_, event| {
        match event {
            Lifecycle::Ready => {
                events.ready.fetch_add(1, Ordering::SeqCst);
            }
            Lifecycle::Failed => {
                events.failed.fetch_add(1, Ordering::SeqCst);
            }
            _ => (),
        }
        Ok(())
    });
    assert!(
        queue
            .bootstrap(Pipeline::new(Authority::new().verifier(), vec![])?)
            .is_err()
    );
    queue.bootstrap(plan)?;
    let applied = calls.clone();
    stero_tenancy::persistent_registry::sync::listen(
        &mut queue,
        Arc::new(node.authority()),
        "profile",
        |_, _| true,
        move |key, event| {
            let applied = applied.clone();
            async move {
                assert_eq!(key.value(), 42);
                assert_eq!(event.local_id, 7);
                assert_eq!(event.fields["name"], "public");
                let id = current_tenant()?;
                if applied.attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(io::Error::other("synthetic interruption").into());
                }
                applied.activated.lock().unwrap().push(id);
                Ok(())
            }
        },
    )?;
    let log = calls.clone();
    let logger = Arc::new(
        run_central(node.issuer.grant_central()?, async {
            let issuer = node.issuer.clone();
            Context::new(node.registry.clone(), HashMap::new(), move |event| {
                assert_eq!(
                    event.tenant_tag,
                    Some(issuer.audit_tag(&current_tenant().unwrap()))
                );
                assert_eq!(event.channel, Channel::Worker);
                log.logged.fetch_add(1, Ordering::SeqCst);
            })
        })
        .await??,
    );
    let seen = calls.clone();
    queue.register("activate.v1", JobScope::Tenant, move |input| {
        let seen = seen.clone();
        let logger = logger.clone();
        async move {
            logger.log(Channel::Worker, LogOutcome::Success).await?;
            let id = current_tenant()?;
            assert_eq!(input.ids, vec![id.clone()]);
            seen.started.lock().unwrap().push(id);
            Ok(())
        }
    })?;
    let retries = calls.clone();
    queue.then("activate.v1", move |input| {
        let retries = retries.clone();
        async move {
            assert_eq!(input.ids[0], current_tenant()?);
            if retries.attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(io::Error::other("retry this step").into());
            }
            Ok(())
        }
    })?;
    let ready = calls.clone();
    queue.then("activate.v1", move |_| {
        let ready = ready.clone();
        async move {
            ready.activated.lock().unwrap().push(current_tenant()?);
            Ok(())
        }
    })?;
    let timeouts = calls.clone();
    queue.register("reject.v1", JobScope::Tenant, |_| async {
        Err(io::Error::other("synthetic failure").into())
    })?;
    let exhausted = calls.clone();
    queue.on_exhausted("reject.v1", move |input| {
        let calls = exhausted.clone();
        async move {
            let id = current_tenant()?;
            assert_eq!(input.ids, std::slice::from_ref(&id));
            calls.activated.lock().unwrap().push(id);
            Ok(())
        }
    })?;
    queue.register("timeout", JobScope::Tenant, move |_| {
        let timeouts = timeouts.clone();
        async move {
            timeouts.attempts.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<laravel::Result<()>>().await
        }
    })?;
    queue.register("report", JobScope::Central, move |_| {
        let calls = calls.clone();
        async move {
            require_central()?;
            calls.central.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })?;
    sqlite_worker_app(node, path, file, queue).await
}

async fn sqlite_worker_app(
    node: &Node,
    path: &Path,
    file: &Path,
    queue: IdQueue,
) -> laravel::Result<(Application, Arc<IdQueue>)> {
    let queue = Arc::new(queue);
    let driver = run_central(node.issuer.grant_central()?, async {
        queue.install().await?;
        queue.sqlite_driver(file).await
    })
    .await??;
    assert!(driver.reserve(&["other".to_owned()]).await.is_err());
    let instance = queue.clone();
    let app = queue_application(path.to_owned())
        .with_config(|config, _| {
            config.queue.default = "proof".into();
            config
                .queue
                .add_connection("proof", QueueConnection::custom("proof").queue("proof"));
        })
        .with_services(move |app| {
            app.instance(instance);
            app.queue().extend("proof", move |_, _| {
                let driver = driver.clone();
                async move { Ok(driver) }
            });
        })
        .create();
    Ok((app, queue))
}

struct MonitorPolicy;

impl TenantAuthorizer for MonitorPolicy {
    async fn allows(&self, request: &Request, id: &TenantId) -> laravel::Result<bool> {
        Ok(request
            .headers()
            .get("x-fixture-tenant")
            .and_then(|value| value.to_str().ok())
            == Some(id.as_str()))
    }
}

#[tokio::test]
async fn feat_13_monitor_scopes_http_traces_and_job_attempts() -> laravel::Result<()> {
    use stero_tenancy::resources::{
        Outcome,
        monitoring::{AttemptState, EventKind, Monitor},
    };

    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let [a, b] = &fixture.ids;
    let monitor = Arc::new(
        run_central(node.issuer.grant_central()?, async {
            Monitor::new(node.registry.clone())
        })
        .await??,
    );
    let resolver =
        ResolveDurableTenant::new(node.authority(), MonitorPolicy).with_monitor(monitor.clone())?;
    assert!(
        ResolveDurableTenant::new(fixture.second.authority(), MonitorPolicy)
            .with_monitor(monitor.clone())
            .is_err()
    );
    let reads = monitor.clone();
    let http = Application::configure()
        .replace_env(Env::default())
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools/{tenant}")
                    .middleware(resolver)
                    .group(|router| {
                        router.get("/trace-secret", || async {
                            use laravel::http::{Response, StatusCode};
                            let status = if current_tenant()?.as_str() == "school-a" {
                                StatusCode::OK
                            } else {
                                StatusCode::UNPROCESSABLE_ENTITY
                            };
                            Ok::<_, laravel::Error>(Response::new(status))
                        });
                        router.get("/monitor", move || {
                            let reads = reads.clone();
                            async move {
                                let events = reads.tenant_events().await?;
                                Ok::<_, laravel::Error>(serde_json::to_string(&events)?)
                            }
                        });
                    });
            });
        })
        .create();
    for (id, status) in [(a, 200), (b, 422)] {
        http.get(format!(
            "/schools/{}/trace-secret?token=query-secret",
            id.as_str()
        ))
        .header("x-fixture-tenant", id.as_str())
        .header("authorization", "Bearer header-secret")
        .await
        .assert_status(status);
    }
    http.get("/schools/school-b/monitor")
        .header("x-fixture-tenant", a.as_str())
        .await
        .assert_not_found();

    let dir = fixture.directory.path();
    let broker = dir.join("monitor-queue.sqlite");
    std::fs::File::create_new(&broker)?;
    let mut queue = service(node, QueueKeys::new("monitor".into(), queue_key(3))?)?
        .with_monitor(monitor.clone())?;
    queue.register("operation-secret", JobScope::Tenant, |_| async {
        if current_tenant()?.as_str() == "school-b" {
            return Err(io::Error::other("handler-secret").into());
        }
        Ok(())
    })?;
    queue.register("central-probe", JobScope::Central, |_| async { Ok(()) })?;
    let (worker, queue) =
        sqlite_worker_app(node, &dir.join("monitor-failed.sqlite"), &broker, queue).await?;
    initialize_queue(&worker).await?;
    let ttl = Duration::from_secs(300);
    let mut jobs = Vec::new();
    for id in [a, b] {
        jobs.push(
            worker
                .scope(async || {
                    run_durable_tenant(node.grant(id).await, async {
                        queue
                            .dispatch_tenant("operation-secret", &["input-secret".parse()?], ttl)
                            .await
                    })
                    .await
                })
                .await?,
        );
    }
    let central = worker
        .scope(async || {
            run_central(
                node.issuer.grant_central()?,
                queue.dispatch_central("central-probe", &[], ttl),
            )
            .await?
        })
        .await?;
    drain_queue(&worker).await;
    drain_queue(&worker).await;

    let own = run_durable_tenant(node.grant(a).await, async {
        assert!(monitor.tenant_events_central(b).await.is_err());
        assert!(monitor.central_events().is_err());
        monitor.tenant_events().await
    })
    .await?;
    assert_eq!(own.len(), 3);
    assert!(matches!(
        own[0].kind,
        EventKind::Trace {
            outcome: Outcome::Success,
            ..
        }
    ));
    for (event, state) in own[1..]
        .iter()
        .zip([AttemptState::Started, AttemptState::HandlerSucceeded])
    {
        assert_eq!(
            event.kind,
            EventKind::Job {
                id: jobs[0],
                attempt: 1,
                state
            }
        );
    }
    let for_b = run_durable_tenant(node.grant(b).await, monitor.tenant_events()).await?;
    assert_eq!(for_b.len(), 5);
    assert!(matches!(
        for_b[0].kind,
        EventKind::Trace {
            outcome: Outcome::Denied,
            ..
        }
    ));
    assert!(
        for_b[1..]
            .iter()
            .all(|event| matches!(event.kind, EventKind::Job { id, .. } if id == jobs[1]))
    );
    assert!(matches!(
        for_b[4].kind,
        EventKind::Job {
            state: AttemptState::HandlerFailed,
            attempt: 2,
            ..
        }
    ));

    run_central(node.issuer.grant_central()?, async {
        assert_eq!(monitor.tenant_events_central(b).await?, for_b);
        let events = monitor.central_events()?;
        assert_eq!(events.len(), 2);
        assert!(
            events
                .iter()
                .all(|event| matches!(event.kind, EventKind::Job { id, .. } if id == central))
        );
        assert!(monitor.tenant_events().await.is_err());
        Ok::<_, laravel::Error>(())
    })
    .await??;
    assert!(monitor.tenant_events().await.is_err());
    let serialized = serde_json::to_string(&own)?;
    let response = http
        .get("/schools/school-a/monitor")
        .header("x-fixture-tenant", a.as_str())
        .await;
    response
        .assert_ok()
        .assert_header("cache-control", "no-store")
        .assert_see(&serialized);
    for secret in [
        "trace-secret",
        "query-secret",
        "header-secret",
        "operation-secret",
        "input-secret",
        "handler-secret",
        "school-a",
        "school-b",
    ] {
        assert!(!serialized.contains(secret));
        assert!(!serde_json::to_string(&for_b)?.contains(secret));
    }
    response
        .assert_dont_see(&jobs[1].to_string())
        .assert_dont_see(&central.to_string());
    node.rotate(a).await;
    assert!(
        run_durable_tenant(node.grant(a).await, monitor.tenant_events())
            .await?
            .is_empty()
    );
    assert_eq!(
        run_durable_tenant(node.grant(b).await, monitor.tenant_events()).await?,
        for_b
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ops_07_mixed_batch_scope_and_uniqueness() -> laravel::Result<()> {
    use stero_tenancy::queue::BatchMember;
    let f = Fixture::new().await;
    let db = f.directory.path().join("failed.sqlite");
    let broker = f.directory.path().join("broker.sqlite");
    std::fs::File::create_new(&broker)?;
    let mut queue = service(&f.first, QueueKeys::new("active".into(), queue_key(3))?)?;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    queue.register("update.v1", JobScope::Tenant, move |_| {
        let log = log.clone();
        async move {
            log.lock().unwrap().push(current_tenant()?);
            Ok(())
        }
    })?;
    queue.unique_until_expiry("update.v1")?;
    let reports = Arc::new(AtomicUsize::new(0));
    let counter = reports.clone();
    queue.register("report.v1", JobScope::Central, move |_| {
        let counter = counter.clone();
        async move {
            require_central()?;
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })?;
    let (app, queue) = sqlite_worker_app(&f.first, &db, &broker, queue).await?;
    initialize_queue(&app).await?;
    app.scope(async || -> laravel::Result<()> {
        run_central(f.first.issuer.grant_central()?, async {
            let a = f.first.registry.get(&f.ids[0]).await?.unwrap();
            let b = f.first.registry.get(&f.ids[1]).await?.unwrap();
            let members = [
                BatchMember {
                    owner: Some(a.revision()),
                    operation: "update.v1",
                    ids: &[],
                },
                BatchMember {
                    owner: Some(b.revision()),
                    operation: "update.v1",
                    ids: &[],
                },
                BatchMember {
                    owner: Some(a.revision()),
                    operation: "update.v1",
                    ids: &[],
                },
                BatchMember {
                    owner: None,
                    operation: "report.v1",
                    ids: &[],
                },
            ];
            let ttl = Duration::from_secs(180);
            let namespace = "n".repeat(64).parse()?;
            let oversized = vec![
                TenantId::custom(&"t".repeat(64), &"é".repeat(128))?
                    .with_namespace(&namespace)?;
                16
            ];
            assert!(
                queue
                    .dispatch_batch(
                        &[
                            BatchMember {
                                owner: None,
                                operation: "report.v1",
                                ids: &[]
                            },
                            BatchMember {
                                owner: None,
                                operation: "report.v1",
                                ids: &oversized
                            },
                        ],
                        ttl,
                        |_| true,
                    )
                    .await
                    .is_err()
            );
            assert!(
                queue
                    .dispatch_batch(&members, ttl, |_| false)
                    .await
                    .is_err()
            );
            assert!(
                queue
                    .dispatch_batch(
                        &[
                            BatchMember {
                                owner: None,
                                operation: "report.v1",
                                ids: &[]
                            },
                            BatchMember {
                                owner: None,
                                operation: "update.v1",
                                ids: &[]
                            },
                        ],
                        ttl,
                        |_| true
                    )
                    .await
                    .is_err()
            );
            let dispatch = async || {
                let result = queue
                    .dispatch_batch(&members, ttl, |jobs| jobs.len() == 4)
                    .await?;
                assert_eq!(result.len(), 4);
                for sent in result {
                    sent?;
                }
                Ok::<_, laravel::Error>(())
            };
            let broker_db = fixture_connection(&broker)?;
            let count = async || {
                broker_db
                    .query("SELECT COUNT(*) FROM tenancy_transport")
                    .scalar::<i64>()
                    .await
            };
            let rollback: laravel::Result<()> = db::transaction(async |_| {
                dispatch().await?;
                assert_eq!(count().await?, Some(0));
                Err(io::Error::other("synthetic batch rollback").into())
            })
            .await;
            assert_eq!(
                rollback
                    .unwrap_err()
                    .downcast_ref::<io::Error>()
                    .unwrap()
                    .to_string(),
                "synthetic batch rollback"
            );
            assert_eq!(count().await?, Some(0));
            db::transaction(async |_| {
                dispatch().await?;
                assert_eq!(count().await?, Some(0));
                Ok(())
            })
            .await?;
            assert_eq!(count().await?, Some(4));
            broker_db.close().await;
            Ok(())
        })
        .await?
    })
    .await?;
    drain_queue(&app).await;
    drain_queue(&app).await;
    assert_eq!(reports.load(Ordering::SeqCst), 1);
    let log = seen.lock().unwrap();
    assert_eq!(log.len(), 2);
    assert!(f.ids.iter().all(|id| log.contains(id)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ops_07_final_callback_only_after_retry() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let calls = Arc::new(Calls::default());
    let db = fixture.directory.path().join("failed.sqlite");
    let file = fixture.directory.path().join("broker.sqlite");
    std::fs::File::create_new(&file)?;
    let (app, queue) = worker(&fixture.first, &db, &file, calls.clone()).await?;
    initialize_queue(&app).await?;
    let ttl = Duration::from_secs(300);
    app.scope(async || -> laravel::Result<()> {
        for id in &fixture.ids {
            run_durable_tenant(fixture.first.grant(id).await, async {
                assert!(queue.dispatch_tenant("report", &[], ttl).await.is_err());
                queue
                    .dispatch_tenant("reject.v1", std::slice::from_ref(id), ttl)
                    .await?;
                Ok(())
            })
            .await?;
        }
        run_central(
            fixture.first.issuer.grant_central()?,
            queue.dispatch_central("report", &[], ttl),
        )
        .await??;
        Ok(())
    })
    .await?;
    drain_queue(&app).await;
    drain_queue(&app).await;
    assert_eq!(calls.central.load(Ordering::SeqCst), 1);
    let seen = calls.activated.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(fixture.ids.iter().all(|id| seen.contains(id)));
    Ok(())
}

#[tokio::test]
async fn ops_07_unsettled_operation_blocks_exhausted_callback() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let tenant = &fixture.ids[0];
    let conn = fixture_connection(&fixture.mappings[0].2)?;
    conn.query(
        "CREATE TRIGGER reject_fixture_update BEFORE UPDATE ON records
        BEGIN SELECT RAISE(ABORT, 'fixture update rejected'); END",
    )
    .statement()
    .await?;
    conn.close().await;
    let databases = node.catalog(&fixture.mappings).await;
    let attempts = Arc::new(AtomicUsize::new(0));
    let callbacks = Arc::new(AtomicUsize::new(0));
    let mut queue = service(node, QueueKeys::new("active".into(), queue_key(3))?)?;
    queue.register("write.v1", JobScope::Tenant, {
        let attempts = attempts.clone();
        move |_| {
            let databases = databases.clone();
            let attempt = attempts.fetch_add(1, Ordering::SeqCst);
            async move {
                if attempt == 0 {
                    return Err(io::Error::other("settled first failure").into());
                }
                databases
                    .current()?
                    .update_text("records", 1, "marker", "changed")
                    .await?;
                Ok(())
            }
        }
    })?;
    queue.on_exhausted("write.v1", {
        let callbacks = callbacks.clone();
        move |_| {
            callbacks.fetch_add(1, Ordering::SeqCst);
            async { Ok(()) }
        }
    })?;
    let dir = fixture.directory.path();
    let broker = dir.join("broker.sqlite");
    std::fs::File::create_new(&broker)?;
    let (app, queue) = sqlite_worker_app(node, &dir.join("failed.sqlite"), &broker, queue).await?;
    initialize_queue(&app).await?;
    app.scope(async || {
        run_durable_tenant(
            node.grant(tenant).await,
            queue.dispatch_tenant("write.v1", &[], Duration::from_secs(30)),
        )
        .await
    })
    .await?;
    drain_queue(&app).await;
    drain_queue(&app).await;
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(callbacks.load(Ordering::SeqCst), 0);
    assert_eq!(node.drain(tenant).await.operations, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn res_13_res_15_mail_worker_timeout_requires_reconciliation() -> laravel::Result<()> {
    use laravel::config::mail::Resend;
    use stero_tenancy::resources::Delivery;
    let f = Fixture::new().await;
    let n = &f.first;
    let id = &f.ids[0];
    let db = f.directory.path().join("failed.sqlite");
    let broker = f.directory.path().join("broker.sqlite");
    std::fs::File::create_new(&broker)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let server = std::thread::spawn(move || {
        crate::delivery::capture(listener, crate::delivery::Receiver::Timeout)
    });
    let mut queue = service(n, QueueKeys::new("active".into(), queue_key(3))?)?;
    let (routes, url) = run_central(n.issuer.grant_central()?, async {
        let row = n.registry.get(id).await?.unwrap();
        let row = n
            .registry
            .replace_domains(row.revision(), &["mail.test"])
            .await?;
        let url = n.registry.background_url(row.revision(), "/notice").await?;
        let routes = Delivery::new(
            n.registry.clone(),
            vec![(
                row.revision().clone(),
                "notice".into(),
                "school@example.test".into(),
            )],
        )?;
        Ok::<_, laravel::Error>((Arc::new(routes), url))
    })
    .await??;
    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = attempts.clone();
    queue.register("notice.v1", JobScope::Tenant, move |_| {
        let routes = routes.clone();
        let url = url.clone();
        let counter = counter.clone();
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            routes.mail("reader@example.test", &url).await
        }
    })?;
    let queue = Arc::new(queue);
    let driver = run_central(n.issuer.grant_central()?, async {
        queue.install().await?;
        queue.sqlite_driver(&broker).await
    })
    .await??;
    let instance = queue.clone();
    let app = queue_application(db)
        .with_config(move |config, _| {
            config.queue.default = "proof".into();
            config
                .queue
                .add_connection("proof", QueueConnection::custom("proof").queue("proof"));
            let mut settings = Resend::new("mail-fixture").endpoint(&endpoint);
            settings.timeout = Duration::from_millis(800).into();
            config.mail.add_mailer("notice", settings);
        })
        .with_services(move |app| {
            app.instance(instance);
            app.queue().extend("proof", move |_, _| {
                let driver = driver.clone();
                async move { Ok(driver) }
            });
        })
        .create();
    initialize_queue(&app).await?;
    app.scope(async || {
        run_durable_tenant(
            n.grant(id).await,
            queue.dispatch_tenant("notice.v1", &[], Duration::from_secs(90)),
        )
        .await
    })
    .await?;
    drain_queue(&app).await;
    drain_queue(&app).await;
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    let captured = tokio::time::timeout(Duration::from_secs(5), async {
        while !server.is_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        server.join().unwrap()
    })
    .await?;
    assert_eq!(captured.len(), 1);
    for message in captured {
        assert!(
            message.contains("https://mail.test/notice")
                && message.contains("school@example.test")
                && message.contains("Bearer mail-fixture")
        );
    }
    assert_eq!(n.drain(id).await.operations, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn feat_06_queued_projection_recovers() -> laravel::Result<()> {
    use stero_tenancy::persistent_registry::sync::{Change, GlobalId, Mutation, Schema};
    let f = Fixture::new().await;
    let calls = Arc::new(Calls::default());
    let db = f.directory.path().join("failed.sqlite");
    let file = f.directory.path().join("broker.sqlite");
    std::fs::File::create_new(&file)?;
    let (app, queue) = worker(&f.first, &db, &file, calls.clone()).await?;
    initialize_queue(&app).await?;
    let key = GlobalId::new("profile", 42)?;
    let registry = &f.first.registry;
    let owner = app
        .scope(async || -> laravel::Result<_> {
            run_central(f.first.issuer.grant_central()?, async {
                registry.install_sync().await?;
                let owner = registry.get(&f.ids[0]).await?.unwrap();
                let schema = Schema {
                    create: &["name"],
                    update: &["name"],
                };
                registry
                    .propagate(
                        &schema,
                        Mutation {
                            key,
                            expected: 0,
                            source: None,
                            change: Change::Create([("name".into(), "public".into())].into()),
                        },
                        |_| true,
                    )
                    .await?;
                registry
                    .propagate(
                        &schema,
                        Mutation {
                            key,
                            expected: 1,
                            source: None,
                            change: Change::Attach(owner.revision(), 7),
                        },
                        |_| true,
                    )
                    .await?;
                key.enqueue(&queue, owner.revision(), 2).await?;
                Ok(owner)
            })
            .await?
        })
        .await?;
    drain_queue(&app).await;
    drain_queue(&app).await;
    assert_eq!(calls.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(&*calls.activated.lock().unwrap(), &f.ids[..1]);
    assert!(
        run_central(
            f.first.issuer.grant_central()?,
            registry.pending_sync(key, owner.revision(), 2)
        )
        .await??
        .is_none()
    );
    Ok(())
}

const SYNC_SCHEMA: stero_tenancy::persistent_registry::sync::Schema =
    stero_tenancy::persistent_registry::sync::Schema {
        create: &["name"],
        update: &["name"],
    };

async fn projection_worker<F, Fut>(
    fixture: &Fixture,
    apply: F,
) -> laravel::Result<(
    Application,
    Arc<IdQueue>,
    stero_tenancy::persistent_registry::RegistryRecord,
    stero_tenancy::persistent_registry::sync::GlobalId,
)>
where
    F: Fn(
            stero_tenancy::persistent_registry::sync::GlobalId,
            stero_tenancy::persistent_registry::sync::Delivery,
        ) -> Fut
        + Send
        + Sync
        + 'static,
    Fut: Future<Output = laravel::Result<()>> + Send + 'static,
{
    use stero_tenancy::persistent_registry::sync::{self, Change, GlobalId, Mutation};
    let node = &fixture.first;
    let mut queue = service(node, QueueKeys::new("active".into(), queue_key(3))?)?;
    sync::listen(
        &mut queue,
        Arc::new(node.authority()),
        "profile",
        |_, _| true,
        apply,
    )?;
    let dir = fixture.directory.path();
    let broker = dir.join("broker.sqlite");
    std::fs::File::create_new(&broker)?;
    let (app, queue) = sqlite_worker_app(node, &dir.join("failed.sqlite"), &broker, queue).await?;
    initialize_queue(&app).await?;
    let key = GlobalId::new("profile", 42)?;
    let owner = run_central(node.issuer.grant_central()?, async {
        let registry = &node.registry;
        registry.install_sync().await?;
        let owner = registry.get(&fixture.ids[0]).await?.unwrap();
        registry
            .propagate(
                &SYNC_SCHEMA,
                Mutation {
                    key,
                    expected: 0,
                    source: None,
                    change: Change::Create([("name".into(), "public".into())].into()),
                },
                |_| true,
            )
            .await?;
        registry
            .propagate(
                &SYNC_SCHEMA,
                Mutation {
                    key,
                    expected: 1,
                    source: None,
                    change: Change::Attach(owner.revision(), 7),
                },
                |_| true,
            )
            .await?;
        Ok::<_, laravel::Error>(owner)
    })
    .await??;
    Ok((app, queue, owner, key))
}

#[tokio::test]
async fn feat_06_feat_07_uncertain_write_and_failed_ack_remain_claimed() -> laravel::Result<()> {
    for fail_write in [true, false] {
        let fixture = Fixture::new().await;
        let node = &fixture.first;
        let attempts = Arc::new(AtomicUsize::new(0));
        let databases = node.catalog(&fixture.mappings).await;
        let (app, queue, owner, key) = projection_worker(&fixture, {
            let attempts = attempts.clone();
            move |_, _| {
                let attempts = attempts.clone();
                let databases = databases.clone();
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    databases
                        .current()?
                        .update_text("records", 1, "marker", "projection")
                        .await?;
                    Ok(())
                }
            }
        })
        .await?;
        let central = fixture_connection(&fixture.directory.path().join("central.sqlite"))?;
        if fail_write {
            let target = fixture_connection(&fixture.mappings[0].2)?;
            target
                .query(
                    "CREATE TRIGGER fail_projection BEFORE UPDATE ON records
                BEGIN SELECT RAISE(ABORT,'fixture denied'); END",
                )
                .statement()
                .await?;
            target.close().await;
        } else {
            central
                .query(
                    "CREATE TRIGGER fail_ack BEFORE UPDATE OF applied ON tenancy_sync_links
                BEGIN SELECT RAISE(ABORT,'fixture denied'); END",
                )
                .statement()
                .await?;
        }
        for _ in 0..2 {
            app.scope(async || {
                run_central(
                    node.issuer.grant_central()?,
                    key.enqueue(&queue, owner.revision(), 2),
                )
                .await?
            })
            .await?;
            drain_queue(&app).await;
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        let phase = central
            .query("SELECT phase FROM tenancy_sync_failures WHERE identity=? AND version=2")
            .bind(owner.tenant_id().canonical_bytes())
            .scalar::<String>()
            .await?;
        assert_eq!(
            phase.as_deref(),
            Some(if fail_write {
                "unsettled"
            } else {
                "acknowledge"
            })
        );
        let claim = run_central(
            node.issuer.grant_central()?,
            node.registry.sync_claim(key, owner.revision()),
        )
        .await??;
        assert_eq!(claim.unwrap().version(), 2);
        assert_eq!(
            node.drain(owner.tenant_id()).await.operations,
            i64::from(fail_write)
        );
    }
    Ok(())
}

#[tokio::test]
async fn feat_06_queued_tombstone_cannot_pass_an_in_flight_update() -> laravel::Result<()> {
    use laravel::event;
    use stero_tenancy::events::SyncedResourceDeleted;
    use stero_tenancy::persistent_registry::sync::{Change, Mutation};
    use tokio::sync::Notify;
    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let effects = Arc::new(Mutex::new(Vec::new()));
    let (app, queue, owner, key) = projection_worker(&fixture, {
        let (started, release, effects) = (started.clone(), release.clone(), effects.clone());
        move |_, event| {
            let (started, release, effects) = (started.clone(), release.clone(), effects.clone());
            async move {
                if event.version == 2 {
                    started.notify_one();
                    release.notified().await;
                }
                effects.lock().unwrap().push((event.version, event.state));
                Ok(())
            }
        }
    })
    .await?;
    let app = Arc::new(app);
    let events = app
        .scope(async || event::fake().only::<SyncedResourceDeleted>())
        .await;
    app.scope(async || {
        run_central(
            node.issuer.grant_central()?,
            key.enqueue(&queue, owner.revision(), 2),
        )
        .await?
    })
    .await?;
    let initial_app = app.clone();
    let first = tokio::spawn(async move {
        initial_app
            .command("queue:work --max-jobs=1 --sleep=0")
            .await
            .assert_successful();
    });
    tokio::time::timeout(Duration::from_secs(10), started.notified()).await?;
    app.scope(async || {
        run_central(node.issuer.grant_central()?, async {
            for (expected, change) in [(2, Change::Delete), (3, Change::ForceDelete)] {
                node.registry
                    .propagate(
                        &SYNC_SCHEMA,
                        Mutation {
                            key,
                            expected,
                            source: None,
                            change,
                        },
                        |_| true,
                    )
                    .await?;
            }
            key.enqueue(&queue, owner.revision(), 4).await
        })
        .await?
    })
    .await?;
    drain_queue(&app).await;
    assert!(effects.lock().unwrap().is_empty());
    events
        .assert_dispatched_times::<SyncedResourceDeleted>(2)
        .assert_not_dispatched_where::<SyncedResourceDeleted>(|event| event.tenant.is_some());
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(10), first).await??;
    app.scope(async || {
        run_central(
            node.issuer.grant_central()?,
            key.enqueue(&queue, owner.revision(), 4),
        )
        .await?
    })
    .await?;
    drain_queue(&app).await;
    app.scope(async || {
        run_central(
            node.issuer.grant_central()?,
            key.enqueue(&queue, owner.revision(), 4),
        )
        .await?
    })
    .await?;
    drain_queue(&app).await;
    assert_eq!(
        *effects.lock().unwrap(),
        [(2, "active".into()), (4, "purged".into())]
    );
    events
        .assert_dispatched_times::<SyncedResourceDeleted>(3)
        .assert_dispatched_where::<SyncedResourceDeleted>(|event| {
            event.kind == key.kind()
                && event.global_id == key.value()
                && event.version == 4
                && event.tenant.as_ref() == Some(owner.tenant_id())
                && event.revision == Some(owner.revision().number())
                && event.force
        });
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_workers_commit_rollback_retry_and_recycle() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let calls = Arc::new(Calls::default());
    let db = fixture.directory.path().join("failed.sqlite");
    let file = fixture.directory.path().join("broker.sqlite");
    std::fs::File::create_new(&file)?;
    let (first, queue) = worker(&fixture.first, &db, &file, calls.clone()).await?;
    initialize_queue(&first).await?;
    let (second, _) = worker(&fixture.second, &db, &file, calls.clone()).await?;
    let ttl = Duration::from_secs(300);
    first
        .scope(async || -> laravel::Result<()> {
            for id in &fixture.ids {
                run_durable_tenant(fixture.first.grant(id).await, async {
                    let rollback: laravel::Result<()> = db::transaction(async |_| {
                        queue
                            .dispatch_tenant("activate.v1", std::slice::from_ref(id), ttl)
                            .await?;
                        Err(io::Error::other("rollback").into())
                    })
                    .await;
                    assert!(rollback.is_err());
                    db::transaction(async |_| {
                        queue
                            .dispatch_tenant("activate.v1", std::slice::from_ref(id), ttl)
                            .await?;
                        Ok(())
                    })
                    .await
                })
                .await?;
            }
            run_central(
                fixture.first.issuer.grant_central()?,
                queue.dispatch_central("report", &[], ttl),
            )
            .await??;
            Ok(())
        })
        .await?;
    tokio::join!(drain_queue(&first), drain_queue(&second));
    drain_queue(&second).await;
    assert_eq!(calls.central.load(Ordering::SeqCst), 1);
    assert_eq!(calls.logged.load(Ordering::SeqCst), 2);
    assert_eq!(calls.ready.load(Ordering::SeqCst), 3);
    assert_eq!(calls.failed.load(Ordering::SeqCst), 1);
    assert_eq!(calls.attempts.load(Ordering::SeqCst), 3);
    for log in [&calls.started, &calls.activated] {
        let entries = log.lock().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(fixture.ids.iter().all(|id| entries.contains(id)));
    }
    for id in &fixture.ids {
        assert!(fixture.first.drain(id).await.is_drained());
    }
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    // Delete after dispatch. Reservation and failure must never reactivate the
    // old tenant or invoke the first listener on a recycled worker.
    let id = &fixture.ids[0];
    first
        .scope(async || {
            run_durable_tenant(
                fixture.first.grant(id).await,
                queue.dispatch_tenant("activate.v1", std::slice::from_ref(id), ttl),
            )
            .await
        })
        .await?;
    run_central(fixture.second.issuer.grant_central()?, async {
        let registry = &fixture.second.registry;
        registry
            .retire(registry.get(id).await?.unwrap().revision())
            .await
    })
    .await??;
    drain_queue(&second).await;
    assert_eq!(calls.logged.load(Ordering::SeqCst), 2);
    assert!(fixture.first.drain(id).await.is_drained());
    Ok(())
}

#[tokio::test]
async fn checkpoint_error_never_retries_completed_listener() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let dir = fixture.directory.path();
    let calls = Arc::new(Calls::default());
    let file = dir.join("broker.sqlite");
    std::fs::File::create_new(&file)?;
    let (app, queue) = worker(
        &fixture.first,
        &dir.join("failed.sqlite"),
        &file,
        calls.clone(),
    )
    .await?;
    initialize_queue(&app).await?;
    fixture_connection(&dir.join("central.sqlite"))?
        .query(
            "CREATE TRIGGER unavailable_checkpoint BEFORE INSERT ON tenancy_queue_steps
                BEGIN SELECT RAISE(ABORT, 'checkpoint unavailable'); END",
        )
        .statement()
        .await?;
    let a = &fixture.ids[0];
    app.scope(async || {
        run_durable_tenant(
            fixture.first.grant(a).await,
            queue.dispatch_tenant(
                "activate.v1",
                std::slice::from_ref(a),
                Duration::from_secs(30),
            ),
        )
        .await
    })
    .await?;
    drain_queue(&app).await;
    assert_eq!(
        calls.started.lock().unwrap().as_slice(),
        std::slice::from_ref(a)
    );
    assert_eq!(calls.failed.load(Ordering::SeqCst), 1);
    assert_eq!(calls.attempts.load(Ordering::SeqCst), 0);
    assert!(calls.activated.lock().unwrap().is_empty());
    assert!(fixture.first.drain(a).await.is_drained());
    Ok(())
}

#[tokio::test]
async fn guarded_sqlite_worker_timeout_quarantines_and_recycles() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let dir = fixture.directory.path();
    let calls = Arc::new(Calls::default());
    let db = dir.join("failed.sqlite");
    let broker = dir.join("broker.sqlite");
    std::fs::File::create_new(&broker)?;
    let (first, queue) = worker(&fixture.first, &db, &broker, calls.clone()).await?;
    initialize_queue(&first).await?;
    let (second, _) = worker(&fixture.second, &db, &broker, calls.clone()).await?;
    let [a, b] = &fixture.ids;
    let ttl = Duration::from_secs(300);
    let timed_out = first
        .scope(async || {
            run_durable_tenant(
                fixture.first.grant(a).await,
                queue.dispatch_tenant("timeout", &[], ttl),
            )
            .await
        })
        .await?;

    // Laravel Rust 0.7.0 uses a 60-second default for this wrapper.
    tokio::time::timeout(
        Duration::from_secs(90),
        first.command("queue:work --max-jobs=1 --sleep=0"),
    )
    .await
    .expect("worker should settle the timeout")
    .assert_successful();
    assert_eq!(calls.attempts.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.first.drain(a).await.executions, 1);
    assert_eq!(current_tenant(), Err(ScopeError::Missing));

    fixture.first.rotate(a).await;
    assert_eq!(fixture.first.drain(a).await.stale, 1);
    first
        .scope(async || {
            run_durable_tenant(
                fixture.first.grant(b).await,
                queue.dispatch_tenant("activate.v1", std::slice::from_ref(b), ttl),
            )
            .await
        })
        .await?;
    drain_queue(&second).await;
    assert_eq!(
        calls.activated.lock().unwrap().as_slice(),
        std::slice::from_ref(b)
    );
    assert_eq!(calls.attempts.load(Ordering::SeqCst), 2);
    assert!(fixture.first.drain(b).await.is_drained());
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    let failures = fixture_connection(&db)?
        .query("SELECT job_id FROM failed_jobs")
        .scalar::<String>()
        .await?;
    assert_eq!(failures, Some(timed_out.to_string()));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guarded_sqlite_workers_isolate_one_thousand_dispatches() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let dir = fixture.directory.path();
    let calls = Arc::new(Calls::default());
    let db = dir.join("failed.sqlite");
    let broker = dir.join("broker.sqlite");
    std::fs::File::create_new(&broker)?;
    let (first, queue) = worker(&fixture.first, &db, &broker, calls.clone()).await?;
    initialize_queue(&first).await?;
    let (second, _) = worker(&fixture.second, &db, &broker, calls.clone()).await?;
    let first = Arc::new(first);
    let start = Arc::new(tokio::sync::Barrier::new(1001));
    let mut dispatches = tokio::task::JoinSet::new();
    for n in 0..1000 {
        let id = fixture.ids[n % 2].clone();
        let grant = fixture.first.grant(&id).await;
        let (start, first, queue) = (start.clone(), first.clone(), queue.clone());
        dispatches.spawn(async move {
            start.wait().await;
            first
                .scope(async || {
                    run_durable_tenant(
                        grant,
                        queue.dispatch_tenant(
                            "activate.v1",
                            std::slice::from_ref(&id),
                            Duration::from_secs(300),
                        ),
                    )
                    .await
                })
                .await
        });
    }
    start.wait().await;
    while let Some(result) = dispatches.join_next().await {
        result??;
    }
    let command = "queue:work --concurrency=4 --stop-when-empty --sleep=0";
    let (left, right) = tokio::time::timeout(Duration::from_secs(120), async {
        tokio::join!(first.command(command), second.command(command))
    })
    .await
    .expect("the workers should drain the fixture");
    left.assert_successful();
    right.assert_successful();
    drain_queue(&second).await;
    assert_eq!(calls.logged.load(Ordering::SeqCst), 1000);
    assert_eq!(calls.failed.load(Ordering::SeqCst), 1);
    let activated = calls.activated.lock().unwrap().clone();
    assert_eq!(activated.len(), 1000);
    for id in &fixture.ids {
        assert_eq!(activated.iter().filter(|seen| *seen == id).count(), 500);
        assert!(fixture.first.drain(id).await.is_drained());
    }
    Ok(())
}
