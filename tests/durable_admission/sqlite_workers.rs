use super::*;
use rust_tenancy_lab::lifecycle::{Event as Lifecycle, Pipeline};
use rust_tenancy_lab::resources::{Channel, Context, Outcome as LogOutcome};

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
    rust_tenancy_lab::persistent_registry::sync::listen(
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
async fn res_13_res_15_mail_worker_timeout_and_retry() -> laravel::Result<()> {
    use laravel::config::mail::Resend;
    use rust_tenancy_lab::resources::Delivery;
    let f = Fixture::new().await;
    let n = &f.first;
    let id = &f.ids[0];
    let db = f.directory.path().join("failed.sqlite");
    let broker = f.directory.path().join("broker.sqlite");
    std::fs::File::create_new(&broker)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let server = std::thread::spawn(move || crate::delivery::capture(listener, true));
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
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    let captured = tokio::time::timeout(Duration::from_secs(5), async {
        while !server.is_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        server.join().unwrap()
    })
    .await?;
    assert_eq!(captured.len(), 2);
    for message in captured {
        assert!(
            message.contains("https://mail.test/notice")
                && message.contains("school@example.test")
                && message.contains("Bearer mail-fixture")
        );
    }
    assert!(n.drain(id).await.is_drained());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn feat_06_queued_projection_recovers() -> laravel::Result<()> {
    use rust_tenancy_lab::persistent_registry::sync::{Change, GlobalId, Mutation, Schema};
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
