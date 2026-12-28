use super::*;
use rust_tenancy_lab::lifecycle::{Event as Lifecycle, Pipeline};
use rust_tenancy_lab::resources::{Channel, Context, Outcome as LogOutcome};

#[derive(Default)]
struct Calls {
    ready: AtomicUsize,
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
        if event == Lifecycle::Ready {
            events.ready.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    });
    assert!(
        queue
            .bootstrap(Pipeline::new(Authority::new().verifier(), vec![])?)
            .is_err()
    );
    queue.bootstrap(plan)?;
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
    queue.register("report", JobScope::Central, move |_| {
        let calls = calls.clone();
        async move {
            require_central()?;
            calls.central.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })?;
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
