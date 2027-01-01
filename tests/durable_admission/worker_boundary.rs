use std::{
    collections::VecDeque,
    time::{SystemTime, UNIX_EPOCH},
};

use laravel::{
    config::queue::ConnectionConfig as QueueConnection,
    model::model,
    queue::{__queueable::ModelRows, Driver, Job, Reservation, ReservedJob},
};
use serde_json::{Value, json};

use super::*;
#[path = "sqlite_workers.rs"]
mod sqlite_workers;

#[model(table = "restoration_probes")]
struct RestorationProbe {
    pub id: i64,
}

#[derive(Queueable)]
struct ModelPayload {
    model: RestorationProbe,
}

struct NativeModelJob(ModelPayload);

// This test alone registers and dispatches NativeModelJob.
static NATIVE_CALLS: Mutex<Vec<&str>> = Mutex::new(Vec::new());

impl Queueable for NativeModelJob {
    fn __store(&self, rows: &mut ModelRows) -> laravel::Result<Value> {
        self.0.__store(rows)
    }

    fn __assemble(stored: Value, rows: &ModelRows) -> laravel::Result<Self> {
        ModelPayload::__assemble(stored, rows).map(Self)
    }

    async fn __restore(stored: Value) -> laravel::Result<Self> {
        NATIVE_CALLS.lock().unwrap().push("restore");
        ModelPayload::__restore(stored).await.map(Self)
    }
}

#[job(tries = 1)]
impl NativeModelJob {
    async fn handle(self) -> laravel::Result<()> {
        assert_eq!(self.0.model.id, 1);
        NATIVE_CALLS.lock().unwrap().push("handle");
        Err(io::Error::other(HANDLER_ERROR).into())
    }

    async fn failed(self) {
        assert_eq!(self.0.model.id, 1);
        NATIVE_CALLS.lock().unwrap().push("failed");
    }
}

#[derive(Default)]
struct Transport {
    pending: Mutex<VecDeque<(String, u32)>>,
    rejected: Mutex<Vec<JobId>>,
    lose_release: bool,
}

struct TestDriver {
    transport: Arc<Transport>,
    guarded: bool,
}

struct Reserved {
    transport: Arc<Transport>,
    queue: String,
    payload: String,
    attempts: u32,
}

impl Driver for TestDriver {
    type Job = Reserved;

    async fn push(&self, _queue: &str, payload: String, delay: Duration) -> laravel::Result<()> {
        assert!(delay.is_zero());
        self.transport
            .pending
            .lock()
            .unwrap()
            .push_back((payload, 0));
        Ok(())
    }

    async fn reserve(&self, queues: &[String]) -> laravel::Result<Option<Reserved>> {
        assert_eq!(queues, ["proof"]);
        let Some((mut payload, attempts)) = self.transport.pending.lock().unwrap().pop_front()
        else {
            return Ok(None);
        };
        if self.guarded {
            let header = serde_json::from_str::<Value>(&payload).unwrap_or(Value::Null);
            if header.get("job").and_then(Value::as_str) != Some(ReadTenantRecord::NAME) {
                let id = header
                    .get("id")
                    .and_then(Value::as_str)
                    .and_then(|id| id.parse::<JobId>().ok());
                self.transport.rejected.lock().unwrap().extend(id);
                // Laravel's unreadable-payload path records the failure before
                // resolving a job registration, including its failure hook.
                payload = json!({"id": id.map(|id| id.to_string())}).to_string();
            }
        }
        Ok(Some(Reserved {
            transport: self.transport.clone(),
            queue: queues[0].clone(),
            payload,
            attempts: attempts + 1,
        }))
    }

    async fn clear(&self, _queue: &str) -> laravel::Result<u64> {
        Ok(self.transport.pending.lock().unwrap().drain(..).count() as u64)
    }
}

impl ReservedJob for Reserved {
    fn queue(&self) -> &str {
        &self.queue
    }
    fn payload(&self) -> &str {
        &self.payload
    }
    fn attempts(&self) -> u32 {
        self.attempts
    }

    async fn renew(&self) -> laravel::Result<Reservation> {
        Ok(Reservation::Held)
    }
    async fn delete(&self) -> laravel::Result<Reservation> {
        Ok(Reservation::Held)
    }

    async fn release(&self, delay: Duration) -> laravel::Result<Reservation> {
        assert!(delay.is_zero());
        // Model a delivery that reappears when its reservation expires.
        self.transport
            .pending
            .lock()
            .unwrap()
            .push_back((self.payload.clone(), self.attempts));
        Ok(if self.transport.lose_release {
            Reservation::Lost
        } else {
            Reservation::Held
        })
    }
}

#[tokio::test]
async fn worker_can_reject_native_models_before_restoration() -> laravel::Result<()> {
    for guarded in [false, true] {
        NATIVE_CALLS.lock().unwrap().clear();
        let fixture = Fixture::new().await;
        let key = Encrypter::new([1; 32], Cipher::Aes256Gcm)?;
        let good = envelope(&fixture.first, &fixture.ids[1], &key).await?;
        let seal = good.sealed.clone();
        let transport = Arc::new(Transport::default());
        let builder = queue_application(fixture.directory.path().join("worker-boundary.sqlite"))
            .with_config(|config, _| {
                config.queue.default = "proof".into();
                config
                    .queue
                    .add_connection("proof", QueueConnection::custom("proof").queue("proof"));
            })
            .with_services({
                let transport = transport.clone();
                move |app| {
                    app.queue().extend("proof", move |_, _| {
                        let transport = transport.clone();
                        async move { Ok(TestDriver { transport, guarded }) }
                    });
                }
            });
        let (app, probe) = queue_worker(&fixture, builder, key).await;
        initialize_queue(&app).await?;
        let native_id = app
            .scope(async || -> laravel::Result<_> {
                let db = db::default_connection()?;
                db.query("CREATE TABLE restoration_probes (id INTEGER PRIMARY KEY)")
                    .statement()
                    .await?;
                db.query("INSERT INTO restoration_probes (id) VALUES (1)")
                    .statement()
                    .await?;
                let native = NativeModelJob(ModelPayload {
                    model: RestorationProbe::find(1)
                        .await?
                        .expect("native fixture model exists"),
                });
                let id = dispatch(native)
                    .await?
                    .expect("native job reached transport");
                dispatch(good)
                    .await?
                    .expect("ID-only job reached transport");
                Ok(id)
            })
            .await?;

        drain_queue(&app).await;
        probe.assert_observed(&seal, &successful_job("B"));
        assert!(transport.pending.lock().unwrap().is_empty());
        let failed = app
            .scope(async || {
                db::default_connection()?
                    .query("SELECT job_id, error FROM failed_jobs")
                    .select_as::<FailedJob>()
                    .await
            })
            .await?;
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].job_id, native_id.to_string());
        if guarded {
            assert_eq!(*transport.rejected.lock().unwrap(), [native_id]);
            assert!(NATIVE_CALLS.lock().unwrap().is_empty());
            assert_ne!(failed[0].error, HANDLER_ERROR);
        } else {
            assert!(transport.rejected.lock().unwrap().is_empty());
            assert_eq!(
                *NATIVE_CALLS.lock().unwrap(),
                ["restore", "handle", "restore", "failed"]
            );
            assert_eq!(failed[0].error, HANDLER_ERROR);
        }
    }
    Ok(())
}

use stero_tenancy::queue::{IdQueue, JobInput, JobScope, QueueKeys};

fn queue_key(byte: u8) -> Encrypter {
    Encrypter::new([byte; 32], Cipher::Aes256Gcm).unwrap()
}

fn protected_app(database: &Path, service: Arc<IdQueue>, transport: Arc<Transport>) -> Application {
    queue_application(database.to_owned())
        .with_config(|config, _| {
            config.queue.default = "proof".into();
            config
                .queue
                .add_connection("proof", QueueConnection::custom("proof").queue("proof"));
        })
        .with_services(move |app| {
            app.instance(service.clone());
            app.queue().extend("proof", move |_, _| {
                let driver = service.guard(TestDriver {
                    transport: transport.clone(),
                    guarded: false,
                });
                async move { Ok(driver) }
            });
        })
        .create()
}

fn service(node: &Node, keys: QueueKeys) -> laravel::Result<IdQueue> {
    IdQueue::new(node.authority(), keys, "proof".into(), "proof".into())
}

#[tokio::test]
async fn standalone_queue_api_lost_release_keeps_retry_closed() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let transport = Arc::new(Transport {
        lose_release: true,
        ..Transport::default()
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let mut queue = service(node, QueueKeys::new("active".into(), queue_key(3))?)?;
    queue.register("work", JobScope::Tenant, {
        let calls = calls.clone();
        move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err(io::Error::other("returned handler error").into()) }
        }
    })?;
    let queue = Arc::new(queue);
    run_central(node.issuer.grant_central()?, queue.install()).await??;
    let app = protected_app(
        &fixture.directory.path().join("failed.sqlite"),
        queue.clone(),
        transport.clone(),
    );
    initialize_queue(&app).await?;
    app.scope(async || {
        run_durable_tenant(
            node.grant(&fixture.ids[0]).await,
            queue.dispatch_tenant("work", &[], Duration::from_secs(30)),
        )
        .await
    })
    .await?;

    drain_queue(&app).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(transport.pending.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn standalone_queue_api_guards_reservations_and_replays_across_workers() -> laravel::Result<()>
{
    let fixture = Fixture::new().await;
    let [a, b] = &fixture.ids;
    let model = TenantId::from_key(&1_i64)?;
    let ttl = Duration::from_secs(600);
    let db = fixture.directory.path().join("public-queue.sqlite");
    let transport = Arc::new(Transport::default());

    let mut producer = service(&fixture.first, QueueKeys::new("old".into(), queue_key(1))?)?;
    for (operation, scope) in [("read", JobScope::Tenant), ("report", JobScope::Central)] {
        producer.register(operation, scope, |_| async {
            unreachable!("the producer never runs a handler")
        })?;
    }
    let producer = Arc::new(producer);
    let app = protected_app(&db, producer.clone(), transport.clone());
    initialize_queue(&app).await?;
    assert!(producer.install().await.is_err());
    run_central(fixture.first.issuer.grant_central()?, producer.install()).await??;

    app.scope(async || -> laravel::Result<()> {
        assert!(producer.dispatch_tenant("read", &[], ttl).await.is_err());
        run_durable_tenant(fixture.first.grant(a).await, async {
            assert!(producer.dispatch_central("report", &[], ttl).await.is_err());
            assert!(producer.dispatch_tenant("report", &[], ttl).await.is_err());
            producer
                .dispatch_tenant("read", std::slice::from_ref(&model), ttl)
                .await?;
            Ok(())
        })
        .await?;
        run_durable_tenant(fixture.first.grant(b).await, async {
            assert_eq!(current_tenant()?, *b);
            Ok(())
        })
        .await?;
        run_central(fixture.first.issuer.grant_central()?, async {
            producer.dispatch_central("report", &[], ttl).await
        })
        .await??;
        Ok(())
    })
    .await?;

    let (tenant_payload, central_payload) = {
        let pending = transport.pending.lock().unwrap();
        assert_eq!(pending.len(), 2);
        (pending[0].0.clone(), pending[1].0.clone())
    };
    {
        let mut pending = transport.pending.lock().unwrap();
        let mut forged: Value = serde_json::from_str(&tenant_payload)?;
        forged["data"]["sealed"] = json!("tampered");
        pending.push_front((forged.to_string(), 0));
        // A real sealed member does not authorize broker-supplied callbacks.
        for field in ["chain", "batch"] {
            let mut embedded: Value = serde_json::from_str(&tenant_payload)?;
            embedded[field] = json!({"job": NativeModelJob::NAME});
            pending.push_front((embedded.to_string(), 0));
        }
        // Raw broker injection bypasses the guarded push.
        let mut native: Value = serde_json::from_str(&tenant_payload)?;
        native["job"] = json!(NativeModelJob::NAME);
        pending.push_front((native.to_string(), 0));
        let mut duplicate: Value = serde_json::from_str(&tenant_payload)?;
        duplicate["id"] = json!("f84bb5a1-553b-4ebc-a084-b0e87553643f");
        pending.push_back((duplicate.to_string(), 0));
        pending.push_back((central_payload.clone(), 0));
    }

    let calls = Arc::new(Mutex::new(Vec::new()));
    let databases = fixture.second.catalog(&fixture.mappings).await;
    let utc: i64 = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?;
    let mut consumer = service(
        &fixture.second,
        QueueKeys::new("new".into(), queue_key(2))?.accept_until(
            "old".into(),
            queue_key(1),
            utc + 600,
        )?,
    )?;
    consumer.register("read", JobScope::Tenant, {
        let calls = calls.clone();
        let a = a.clone();
        move |input: JobInput| {
            let calls = calls.clone();
            let databases = databases.clone();
            let a = a.clone();
            // Check scope even while the handler builds its future.
            assert_eq!(current_tenant(), Ok(a));
            async move {
                assert_eq!(input.ids, [TenantId::from_key(&1_i64)?]);
                let row = databases
                    .current()?
                    .find::<Record>("records", 1)
                    .await?
                    .unwrap();
                assert_eq!(row.marker, "A");
                assert!(
                    databases
                        .current()?
                        .find::<Record>("records", 9999)
                        .await?
                        .is_none()
                );
                let mut calls = calls.lock().unwrap();
                calls.push((row.marker, input.dispatch_id));
                if calls.iter().filter(|(marker, _)| marker == "A").count() == 1 {
                    return Err(io::Error::other("private synthetic handler detail").into());
                }
                Ok(())
            }
        }
    })?;
    consumer.register("report", JobScope::Central, {
        let calls = calls.clone();
        move |input| {
            let calls = calls.clone();
            require_central().unwrap();
            async move {
                require_central()?;
                calls
                    .lock()
                    .unwrap()
                    .push(("central".into(), input.dispatch_id));
                Ok(())
            }
        }
    })?;
    let worker = protected_app(&db, Arc::new(consumer), transport.clone());
    drain_queue(&worker).await;
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    {
        let calls = calls.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .map(|(scope, _)| scope.as_str())
                .collect::<Vec<_>>(),
            ["A", "central", "A"]
        );
        assert_eq!(calls[0].1, calls[2].1);
    }
    assert!(transport.pending.lock().unwrap().is_empty());

    for old_until in [Some(utc + 600), Some(utc), None] {
        let mut keys = QueueKeys::new("new".into(), queue_key(2))?;
        if let Some(until) = old_until {
            keys = keys.accept_until("old".into(), queue_key(1), until)?;
        }
        let mut restarted = service(&fixture.second, keys)?;
        restarted.register("report", JobScope::Central, |_| async {
            panic!("replay reached a handler")
        })?;
        let worker = protected_app(&db, Arc::new(restarted), transport.clone());
        if old_until == Some(utc + 600) {
            transport
                .pending
                .lock()
                .unwrap()
                .push_back((central_payload.clone(), 0));
        } else {
            // A fresh dispatch distinguishes expiry and revocation from replay.
            app.scope(async || {
                run_central(fixture.first.issuer.grant_central()?, async {
                    producer.dispatch_central("report", &[], ttl).await
                })
                .await?
            })
            .await?;
        }
        drain_queue(&worker).await;
        assert!(transport.pending.lock().unwrap().is_empty());
    }

    app.scope(async || {
        run_central(fixture.first.issuer.grant_central()?, async {
            producer.dispatch_central("report", &[], ttl).await
        })
        .await?
    })
    .await?;
    {
        let mut pending = transport.pending.lock().unwrap();
        let duplicate = pending.front().unwrap().clone();
        pending.push_back(duplicate);
    }
    let mut peer = service(&fixture.second, QueueKeys::new("old".into(), queue_key(1))?)?;
    peer.register("report", JobScope::Central, |_| async { Ok(()) })?;
    let first = producer.guard(TestDriver {
        transport: transport.clone(),
        guarded: false,
    });
    let second = Arc::new(peer).guard(TestDriver {
        transport,
        guarded: false,
    });
    let queues = ["proof".into()];
    let (left, right) = tokio::try_join!(first.reserve(&queues), second.reserve(&queues))?;
    let admitted = [left.unwrap(), right.unwrap()]
        .iter()
        .filter(|job| {
            serde_json::from_str::<Value>(job.payload())
                .unwrap()
                .get("job")
                .is_some()
        })
        .count();
    assert_eq!(admitted, 1);
    Ok(())
}
