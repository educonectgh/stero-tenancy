use std::{collections::HashMap, io, sync::Mutex, time::Duration};

use laravel::{
    Application,
    config::Env,
    container::Inject,
    crypt::{Cipher, Encrypter},
    event::Event,
    foundation::ApplicationBuilder,
    queue::{
        self, Attempt, JobId, JobTimedOut, Queueable, callback, dispatch,
        events::{JobOutcome, JobProcessed},
        job,
    },
    testing::MakesConsoleRequests,
    time::ToSpan,
};

use super::*;
use stero_tenancy::{queue::CleanWorker, require_central};

#[path = "worker_boundary.rs"]
mod worker_boundary;

const INVALID: &str = "queue envelope authentication failed";
const STALE: &str = "queue envelope revision is stale";
const HANDLER_ERROR: &str = "synthetic job error";
const CENTRAL_OPERATION: &str = "read-central-queue";

// The native worker can restore only this string. The test app controls the
// only path that interprets the identifiers and loads a tenant row.
#[derive(Clone, Queueable)]
struct ReadTenantRecord {
    sealed: String,
}

#[job(tries = 2)]
impl ReadTenantRecord {
    fn middleware(&self) -> CleanWorker {
        CleanWorker
    }

    async fn handle(self, attempt: &Attempt, probe: Inject<Arc<Probe>>) -> laravel::Result<()> {
        let marker = match probe
            .observe(&self.sealed, Stage::Attempt(attempt.number()))
            .await
        {
            Ok(marker) => marker,
            Err(error) => {
                attempt.fail(error);
                return Ok(());
            }
        };
        if marker == "A" || attempt.number() == 1 {
            return Err(io::Error::other(HANDLER_ERROR).into());
        }
        Ok(())
    }

    async fn failed(self, attempt: &Attempt, probe: Inject<Arc<Probe>>) {
        let _ = probe
            .observe(&self.sealed, Stage::Failure(attempt.number()))
            .await;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Attempt(u32),
    Failure(u32),
    Then,
    Catch,
    Finally,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Read(String),
    Rejected(String),
}

#[derive(Queueable)]
struct ReadCentralQueue {
    sealed: String,
}

#[job(tries = 1)]
impl ReadCentralQueue {
    fn middleware(&self) -> CleanWorker {
        CleanWorker
    }

    async fn handle(self, probe: Inject<Arc<Probe>>) -> laravel::Result<()> {
        assert_eq!(current_tenant(), Err(ScopeError::Missing));
        match probe.key.decrypt::<String>(&self.sealed) {
            Ok(operation) if operation == CENTRAL_OPERATION => {}
            _ => return Err(io::Error::other(INVALID).into()),
        }

        run_central(probe.issuer.grant_central()?, async {
            require_central()?;
            assert_eq!(current_tenant(), Err(ScopeError::Conflict));
            probe.record_read(&self.sealed);
            assert!(
                db::default_connection()?
                    .query("SELECT COUNT(*) FROM jobs")
                    .scalar::<i64>()
                    .await?
                    .is_some()
            );
            Ok::<_, laravel::Error>(())
        })
        .await??;
        assert_eq!(current_tenant(), Err(ScopeError::Missing));
        Ok(())
    }
}

#[derive(Queueable)]
struct CheckWorker {}

#[job]
impl CheckWorker {
    fn middleware(&self) -> CleanWorker {
        CleanWorker
    }

    async fn handle(self) -> laravel::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn middleware_rejects_inherited_authority_without_clearing_the_parent() -> laravel::Result<()>
{
    let fixture = Fixture::new().await;
    let app = Application::configure()
        .replace_env(Env::default())
        .create();
    app.scope(async || -> laravel::Result<()> {
        run_central(fixture.first.issuer.grant_central()?, async {
            assert!(queue::dispatch_sync(CheckWorker {}).await.is_err());
            require_central()
        })
        .await??;
        let tenant = &fixture.ids[0];
        run_durable_tenant(fixture.first.grant(tenant).await, async {
            assert!(queue::dispatch_sync(CheckWorker {}).await.is_err());
            assert_eq!(current_tenant()?, *tenant);
            Ok(())
        })
        .await?;
        queue::dispatch_sync(CheckWorker {}).await
    })
    .await
}

async fn dispatch_central(key: &Encrypter) -> laravel::Result<(JobId, String)> {
    require_central()?;
    let sealed = key.encrypt(CENTRAL_OPERATION)?;
    let id = dispatch(ReadCentralQueue {
        sealed: sealed.clone(),
    })
    .await?
    .expect("central job was queued");
    Ok((id, sealed))
}

struct Probe {
    issuer: Authority,
    durable: DurableAuthority,
    databases: Arc<TenantDatabases>,
    key: Encrypter,
    observations: Mutex<HashMap<String, Vec<(Stage, Outcome)>>>,
    reads: Mutex<HashMap<String, usize>>,
}

impl Probe {
    fn record_read(&self, sealed: &str) {
        *self
            .reads
            .lock()
            .unwrap()
            .entry(sealed.to_owned())
            .or_default() += 1;
    }

    async fn observe(&self, sealed: &str, stage: Stage) -> laravel::Result<String> {
        assert!(matches!(current_tenant(), Err(ScopeError::Missing)));
        let result = self.load(sealed).await;
        assert!(matches!(current_tenant(), Err(ScopeError::Missing)));
        let outcome = match &result {
            Ok(marker) => Outcome::Read(marker.clone()),
            Err(error) => Outcome::Rejected(error.to_string()),
        };
        self.observations
            .lock()
            .unwrap()
            .entry(sealed.to_owned())
            .or_default()
            .push((stage, outcome));
        result
    }

    fn assert_observed(&self, sealed: &str, expected: &[(Stage, Outcome)]) {
        let observations = self.observations.lock().unwrap();
        assert_eq!(
            observations.get(sealed).map_or(&[][..], Vec::as_slice),
            expected
        );
        let expected_reads = expected
            .iter()
            .filter(|(_, outcome)| matches!(outcome, Outcome::Read(_)))
            .count();
        assert_eq!(
            self.reads
                .lock()
                .unwrap()
                .get(sealed)
                .copied()
                .unwrap_or_default(),
            expected_reads
        );
    }

    async fn admit(&self, sealed: &str) -> laravel::Result<(TenantId, i64, DurableTenantGrant)> {
        let (tenant, revision, model_id): (String, i64, i64) = self
            .key
            .decrypt(sealed)
            .map_err(|_| io::Error::other(INVALID))?;
        let tenant: TenantId = tenant.parse()?;
        let grant = run_central(self.issuer.grant_central()?, async {
            let candidate = self.durable.observe(&tenant).await?;
            if candidate.revision().number() != revision {
                return Err(io::Error::other(STALE).into());
            }
            Ok::<_, laravel::Error>(self.durable.authorize(candidate)?)
        })
        .await??;
        Ok((tenant, model_id, grant))
    }

    async fn load(&self, sealed: &str) -> laravel::Result<String> {
        let (tenant, model_id, grant) = self.admit(sealed).await?;
        run_durable_tenant(grant, async {
            assert_eq!(current_tenant()?, tenant);
            let connection = self.databases.current()?;
            self.record_read(sealed);
            let row = connection
                .find::<Record>("records", model_id)
                .await
                .expect("fixture model read succeeds")
                .expect("fixture model exists");
            Ok(row.marker)
        })
        .await
    }
}

#[derive(Queueable)]
struct ObserveCallback {
    sealed: String,
}

impl From<&ReadTenantRecord> for ObserveCallback {
    fn from(job: &ReadTenantRecord) -> Self {
        Self {
            sealed: job.sealed.clone(),
        }
    }
}

#[callback]
impl ObserveCallback {
    async fn then(self, probe: Inject<Arc<Probe>>) {
        let _ = probe.observe(&self.sealed, Stage::Then).await;
    }

    async fn catch(self, probe: Inject<Arc<Probe>>) {
        let _ = probe.observe(&self.sealed, Stage::Catch).await;
    }

    async fn finally(self, probe: Inject<Arc<Probe>>) {
        let _ = probe.observe(&self.sealed, Stage::Finally).await;
    }
}

async fn envelope(
    node: &Node,
    id: &TenantId,
    key: &Encrypter,
) -> laravel::Result<ReadTenantRecord> {
    let durable = node.authority();
    let sealed = run_central(node.issuer.grant_central()?, async {
        let candidate = durable.observe(id).await?;
        let revision = candidate.revision().number();
        let grant = durable.authorize(candidate)?;
        run_durable_tenant(grant, async {
            Ok(key.encrypt((current_tenant()?.as_str(), revision, 1_i64))?)
        })
        .await
    })
    .await??;
    Ok(ReadTenantRecord { sealed })
}

fn queue_application(database: PathBuf) -> ApplicationBuilder {
    Application::configure()
        .replace_env(Env::default())
        .with_config(move |config, _| {
            config.queue.default = "database".into();
            config.database.default = "queue".into();
            config.database.connections.insert(
                "queue".into(),
                ConnectionConfig::sqlite(
                    SqliteOptions::new()
                        .filename(&database)
                        .create_if_missing(true),
                ),
            );
        })
}

async fn initialize_queue(app: &Application) -> laravel::Result<()> {
    mod queue_tables {
        laravel::queue::tables!();
    }

    app.scope(async || db::transaction(queue_tables::migrate).await)
        .await
}

async fn work_queue(
    fixture: &Fixture,
    database: PathBuf,
    key: Encrypter,
) -> (Application, Arc<Probe>) {
    let (app, probe) = queue_worker(fixture, queue_application(database), key).await;
    drain_queue(&app).await;
    (app, probe)
}

async fn queue_worker(
    fixture: &Fixture,
    app: ApplicationBuilder,
    key: Encrypter,
) -> (Application, Arc<Probe>) {
    let probe = Arc::new(Probe {
        issuer: fixture.second.issuer.clone(),
        durable: fixture.second.authority(),
        databases: fixture.second.catalog(&fixture.mappings).await,
        key,
        observations: Mutex::default(),
        reads: Mutex::default(),
    });
    let app = app
        .with_services({
            let probe = probe.clone();
            move |services| {
                services.instance(probe);
            }
        })
        .create();
    (app, probe)
}

async fn drain_queue(app: &Application) {
    tokio::time::timeout(
        Duration::from_secs(15),
        app.command("queue:work --stop-when-empty --sleep=0"),
    )
    .await
    .expect("worker should drain the queue")
    .assert_successful();
}

fn successful_job(marker: &str) -> [(Stage, Outcome); 2] {
    [
        (Stage::Attempt(1), Outcome::Read(marker.into())),
        (Stage::Attempt(2), Outcome::Read(marker.into())),
    ]
}

fn rejected_job(error: &str) -> [(Stage, Outcome); 2] {
    [
        (Stage::Attempt(1), Outcome::Rejected(error.into())),
        (Stage::Failure(1), Outcome::Rejected(error.into())),
    ]
}

#[tokio::test]
async fn id_only_queue_jobs_check_freshness_before_tenant_model_reads() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let [a, b] = &fixture.ids;
    let key = Encrypter::new([1; 32], Cipher::Aes256Gcm)?;
    let database = fixture.directory.path().join("queue.sqlite");
    let dispatcher = queue_application(database.clone()).create();

    initialize_queue(&dispatcher).await?;
    let ((job_a, seal_a), seal_b, (stale_id, stale_seal), (tampered_id, tampered_seal)) =
        dispatcher.scope(async || -> laravel::Result<_> {
        let db = db::default_connection()?;
        let valid_a = envelope(&fixture.first, a, &key).await?;
        let seal_a = valid_a.sealed.clone();
        let job_a = dispatch(valid_a).await?.unwrap();
        let stale = envelope(&fixture.first, b, &key).await?;
        let stale_seal = stale.sealed.clone();
        let stale_id = dispatch(stale).await?.unwrap();
        fixture.second.rotate(b).await;
        let valid_b = envelope(&fixture.first, b, &key).await?;
        let seal_b = valid_b.sealed.clone();
        dispatch(valid_b).await?.expect("B job was queued");
        let tampered_id = dispatch(envelope(&fixture.first, b, &key).await?).await?.unwrap();

        // Replace B's queued envelope with a structurally valid one that claims
        // A and that was sealed with a key the worker does not trust.
        let foreign_key = Encrypter::new([2; 32], Cipher::Aes256Gcm)?;
        let replacement = envelope(&fixture.first, a, &foreign_key).await?;
        let changed = db.query("UPDATE jobs SET payload = json_set(payload, '$.data.sealed', ?) WHERE json_extract(payload, '$.id') = ?")
            .bind(replacement.sealed.clone()).bind(tampered_id.to_string()).statement().await?;
        assert_eq!(changed.rows_affected(), 1);
        Ok(((job_a, seal_a), seal_b, (stale_id, stale_seal), (tampered_id, replacement.sealed)))
    }).await?;

    let (app, probe) = work_queue(&fixture, database, key).await;
    probe.assert_observed(
        &seal_a,
        &[
            (Stage::Attempt(1), Outcome::Read("A".into())),
            (Stage::Attempt(2), Outcome::Read("A".into())),
            (Stage::Failure(2), Outcome::Read("A".into())),
        ],
    );
    probe.assert_observed(&seal_b, &successful_job("B"));
    probe.assert_observed(&stale_seal, &rejected_job(STALE));
    probe.assert_observed(&tampered_seal, &rejected_job(INVALID));

    app.scope(async || -> laravel::Result<()> {
        let db = db::default_connection()?;
        let failures = db
            .query("SELECT job_id, error FROM failed_jobs")
            .select_as::<FailedJob>()
            .await?;
        assert_eq!(
            failures
                .into_iter()
                .map(|failure| (failure.job_id, failure.error))
                .collect::<std::collections::HashMap<_, _>>(),
            [
                (job_a.to_string(), HANDLER_ERROR.to_owned()),
                (stale_id.to_string(), STALE.to_owned()),
                (tampered_id.to_string(), INVALID.to_owned()),
            ]
            .into()
        );
        assert_eq!(
            db.query("SELECT COUNT(*) FROM jobs")
                .scalar::<i64>()
                .await?,
            Some(0)
        );
        Ok(())
    })
    .await?;
    Ok(())
}

#[derive(db::FromRow)]
struct FailedJob {
    job_id: String,
    error: String,
}

#[derive(Queueable)]
struct TimeoutRead {
    sealed: String,
    interrupt_scope: bool,
}

#[job(tries = 2, timeout = 500.milliseconds(), backoff = 60.seconds())]
impl TimeoutRead {
    async fn handle(self, attempt: &Attempt, probe: Inject<Arc<Probe>>) -> laravel::Result<()> {
        assert_eq!(current_tenant(), Err(ScopeError::Missing));
        if attempt.number() == 1 && self.interrupt_scope {
            let (tenant, _, grant) = probe.admit(&self.sealed).await?;
            return run_durable_tenant(grant, async {
                assert_eq!(current_tenant()?, tenant);
                std::future::pending().await
            })
            .await;
        }

        if let Err(error) = probe
            .observe(&self.sealed, Stage::Attempt(attempt.number()))
            .await
        {
            attempt.fail(error);
            return Ok(());
        }
        if attempt.number() == 1 {
            // The read and its execution lease have settled. The worker can
            // still time out while the job is waiting outside tenant scope.
            std::future::pending().await
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
async fn worker_timeout_requeues_and_preserves_durable_lease_safety() -> laravel::Result<()> {
    for interrupt_scope in [false, true] {
        let fixture = Fixture::new().await;
        let [a, b] = &fixture.ids;
        let key = Encrypter::new([1; 32], Cipher::Aes256Gcm)?;
        let database = fixture.directory.path().join("timeout.sqlite");
        let dispatcher = queue_application(database.clone()).create();
        initialize_queue(&dispatcher).await?;
        let a_seal = envelope(&fixture.first, a, &key).await?.sealed;
        let job_b = envelope(&fixture.first, b, &key).await?;
        let b_seal = job_b.sealed.clone();
        let (a_job, b_job) = dispatcher
            .scope(async || -> laravel::Result<_> {
                let a_job = dispatch(TimeoutRead {
                    sealed: a_seal.clone(),
                    interrupt_scope,
                })
                .await?
                .unwrap();
                let b_job = dispatch(job_b).await?.unwrap();
                Ok((a_job, b_job))
            })
            .await?;

        let events = Arc::new(Mutex::new(Vec::new()));
        let builder = queue_application(database).with_events({
            let events = events.clone();
            let reader = Arc::new(Node {
                issuer: fixture.first.issuer.clone(),
                registry: fixture.first.registry.clone(),
            });
            let tenant = a.clone();
            move |dispatcher, _| {
                dispatcher.listen(move |event: Event<JobProcessed>| {
                    let events = events.clone();
                    let reader = reader.clone();
                    let tenant = tenant.clone();
                    async move {
                        assert_eq!(current_tenant(), Err(ScopeError::Missing));
                        let leases = reader.drain(&tenant).await;
                        events.lock().unwrap().push((
                            event.job.id,
                            event.job.attempt,
                            event.outcome,
                            event
                                .error
                                .as_ref()
                                .is_some_and(|error| error.is::<JobTimedOut>()),
                            leases,
                        ));
                    }
                });
            }
        });
        let (worker, probe) = queue_worker(&fixture, builder, key).await;
        drain_queue(&worker).await;

        let expected_leases = DrainStatus {
            executions: i64::from(interrupt_scope),
            operations: 0,
            stale: 0,
        };
        assert_eq!(
            *events.lock().unwrap(),
            [
                (a_job, 1, JobOutcome::Retrying, true, expected_leases),
                (b_job, 1, JobOutcome::Retrying, false, expected_leases),
                (b_job, 2, JobOutcome::Succeeded, false, expected_leases),
            ]
        );
        probe.assert_observed(&b_seal, &successful_job("B"));
        assert!(fixture.first.drain(b).await.is_drained());

        // Rotating the old incarnation's authority must not clear the lease
        // that the cancelled future did not settle.
        if interrupt_scope {
            fixture.first.rotate(a).await;
        }
        worker.travel(60.seconds());
        drain_queue(&worker).await;
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!((events[3].0, events[3].1, events[3].3), (a_job, 2, false));
        if interrupt_scope {
            assert_eq!(events[3].2, JobOutcome::Failed);
            assert_eq!(
                events[3].4,
                DrainStatus {
                    executions: 1,
                    operations: 0,
                    stale: 1
                }
            );
            probe.assert_observed(
                &a_seal,
                &[(Stage::Attempt(2), Outcome::Rejected(STALE.into()))],
            );
        } else {
            assert_eq!(events[3].2, JobOutcome::Succeeded);
            assert!(events[3].4.is_drained());
            probe.assert_observed(&a_seal, &successful_job("A"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn queue_keeps_dispatch_identity_and_requires_central_authority() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let [a, b] = &fixture.ids;
    let key = Encrypter::new([1; 32], Cipher::Aes256Gcm)?;
    let database = fixture.directory.path().join("central-queue.sqlite");
    let dispatcher = queue_application(database.clone()).create();
    initialize_queue(&dispatcher).await?;

    let job_a = envelope(&fixture.first, a, &key).await?;
    let job_b = envelope(&fixture.first, b, &key).await?;
    let forged = envelope(&fixture.first, b, &key).await?.sealed;
    let (job_a_id, central_seal, forged_id) = dispatcher
        .scope(async || -> laravel::Result<_> {
            let job_a_id = run_durable_tenant(fixture.first.grant(a).await, async {
                assert_eq!(current_tenant()?, *a);
                Ok(dispatch(job_a.clone()).await?.expect("A job was queued"))
            })
            .await?;
            let (_, central_seal) = run_central(
                fixture.first.issuer.grant_central()?,
                dispatch_central(&key),
            )
            .await??;

            let forged_id = run_durable_tenant(fixture.first.grant(b).await, async {
                assert_eq!(current_tenant()?, *b);
                let denied = dispatch_central(&key).await.unwrap_err();
                assert_eq!(
                    denied.downcast_ref::<ScopeError>(),
                    Some(&ScopeError::Conflict)
                );

                // The raw transport can carry an arbitrary job. A valid tenant
                // envelope must still confer no central authority at consumption.
                let forged_id = dispatch(ReadCentralQueue {
                    sealed: forged.clone(),
                })
                .await?
                .expect("forged job reached the transport");
                dispatch(job_b.clone()).await?.expect("B job was queued");
                Ok(forged_id)
            })
            .await?;
            assert_eq!(
                db::default_connection()?
                    .query("SELECT COUNT(*) FROM jobs")
                    .scalar::<i64>()
                    .await?,
                Some(4),
            );
            Ok((job_a_id, central_seal, forged_id))
        })
        .await?;

    let (worker, probe) = work_queue(&fixture, database, key).await;
    probe.assert_observed(
        &job_a.sealed,
        &[
            (Stage::Attempt(1), Outcome::Read("A".into())),
            (Stage::Attempt(2), Outcome::Read("A".into())),
            (Stage::Failure(2), Outcome::Read("A".into())),
        ],
    );
    probe.assert_observed(&job_b.sealed, &successful_job("B"));
    probe.assert_observed(&forged, &[]);
    assert_eq!(probe.reads.lock().unwrap().get(&central_seal), Some(&1));

    worker
        .scope(async || {
            let db = db::default_connection()?;
            let failures = db
                .query("SELECT job_id, error FROM failed_jobs")
                .select_as::<FailedJob>()
                .await?;
            assert_eq!(
                failures
                    .into_iter()
                    .map(|job| (job.job_id, job.error))
                    .collect::<HashMap<_, _>>(),
                [
                    (job_a_id.to_string(), HANDLER_ERROR.into()),
                    (forged_id.to_string(), INVALID.into())
                ]
                .into(),
            );
            assert_eq!(
                db.query("SELECT COUNT(*) FROM jobs")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
            Ok(())
        })
        .await
}

#[tokio::test]
async fn id_only_queue_workflows_admit_every_job_and_callback() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let [a, b] = &fixture.ids;
    let key = Encrypter::new([1; 32], Cipher::Aes256Gcm)?;
    let foreign_key = Encrypter::new([2; 32], Cipher::Aes256Gcm)?;
    let database = fixture.directory.path().join("workflow.sqlite");
    let dispatcher = queue_application(database.clone()).create();
    initialize_queue(&dispatcher).await?;

    let fresh = |tenant| envelope(&fixture.first, tenant, &key);
    let stale_batch_job = fresh(b).await?;
    let stale_batch_callback = fresh(b).await?;
    let stale_chain_job = fresh(b).await?;
    let stale_callback = fresh(b).await?;
    fixture.second.rotate(b).await;
    let tampered_batch_job = envelope(&fixture.first, a, &foreign_key).await?;
    let tampered_batch_callback = envelope(&fixture.first, a, &foreign_key).await?;
    let tampered_chain_job = envelope(&fixture.first, a, &foreign_key).await?;
    let tampered_callback = envelope(&fixture.first, a, &foreign_key).await?;

    let successful_batch_job = fresh(b).await?;
    let then = fresh(a).await?;
    let finally = fresh(b).await?;
    let unexpected_callback = fresh(a).await?;
    let successful_batch = dispatcher
        .scope(async || {
            queue::batch([successful_batch_job.clone()])
                .then(ObserveCallback::from(&then))
                .catch(ObserveCallback::from(&unexpected_callback))
                .finally(ObserveCallback::from(&finally))
                .await
        })
        .await?;

    let mut failed_batches = Vec::new();
    for (rejected, denied_callback, reason) in [
        (&stale_batch_job, &stale_batch_callback, STALE),
        (&tampered_batch_job, &tampered_batch_callback, INVALID),
    ] {
        let survivor = fresh(b).await?;
        let catch = fresh(a).await?;
        let id = dispatcher
            .scope(async || {
                queue::batch([rejected.clone(), survivor.clone()])
                    .allow_failures()
                    .then(ObserveCallback::from(&unexpected_callback))
                    .catch(ObserveCallback::from(&catch))
                    .finally(ObserveCallback::from(denied_callback))
                    .await
            })
            .await?;
        failed_batches.push((id, survivor, catch, rejected, denied_callback, reason));
    }

    let chain_head = fresh(b).await?;
    let chain_tail = fresh(b).await?;
    dispatcher
        .scope(async || {
            queue::chain([chain_head.clone(), chain_tail.clone()])
                .catch(ObserveCallback::from(&unexpected_callback))
                .await
        })
        .await?;

    let mut chains = Vec::new();
    for (next, denied_callback, reason) in [
        (&stale_chain_job, &stale_callback, STALE),
        (&tampered_chain_job, &tampered_callback, INVALID),
    ] {
        let head = fresh(b).await?;
        let tail = fresh(b).await?;
        let catch = fresh(a).await?;
        dispatcher
            .scope(async || {
                queue::chain([head.clone(), next.clone(), tail.clone()])
                    .catch(ObserveCallback::from(&catch))
                    .catch(ObserveCallback::from(denied_callback))
                    .await
            })
            .await?;
        chains.push((head, next, tail, catch, denied_callback, reason));
    }

    let (worker, probe) = work_queue(&fixture, database, key).await;
    worker
        .scope(async || -> laravel::Result<()> {
            let batch = queue::find_batch(successful_batch)
                .await?
                .expect("successful batch exists");
            assert_eq!((batch.pending_jobs(), batch.failed_jobs()), (0, 0));
            assert!(batch.finished_at().is_some());

            for (id, survivor, catch, rejected, denied_callback, reason) in failed_batches {
                let batch = queue::find_batch(id).await?.expect("failed batch exists");
                assert_eq!((batch.processed_jobs(), batch.failed_jobs()), (1, 1));
                assert!(batch.finished_at().is_some());
                probe.assert_observed(&survivor.sealed, &successful_job("B"));
                probe.assert_observed(&catch.sealed, &[(Stage::Catch, Outcome::Read("A".into()))]);
                probe.assert_observed(&rejected.sealed, &rejected_job(reason));
                probe.assert_observed(
                    &denied_callback.sealed,
                    &[(Stage::Finally, Outcome::Rejected(reason.into()))],
                );
            }

            let db = db::default_connection()?;
            assert_eq!(
                db.query("SELECT COUNT(*) FROM jobs")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
            assert_eq!(
                db.query("SELECT COUNT(*) FROM failed_jobs")
                    .scalar::<i64>()
                    .await?,
                Some(4)
            );
            Ok(())
        })
        .await?;

    probe.assert_observed(&successful_batch_job.sealed, &successful_job("B"));
    probe.assert_observed(&then.sealed, &[(Stage::Then, Outcome::Read("A".into()))]);
    probe.assert_observed(
        &finally.sealed,
        &[(Stage::Finally, Outcome::Read("B".into()))],
    );
    probe.assert_observed(&unexpected_callback.sealed, &[]);
    probe.assert_observed(&chain_head.sealed, &successful_job("B"));
    probe.assert_observed(&chain_tail.sealed, &successful_job("B"));
    for (head, next, tail, catch, denied_callback, reason) in chains {
        probe.assert_observed(&head.sealed, &successful_job("B"));
        probe.assert_observed(&next.sealed, &rejected_job(reason));
        probe.assert_observed(&tail.sealed, &[]);
        probe.assert_observed(&catch.sealed, &[(Stage::Catch, Outcome::Read("A".into()))]);
        probe.assert_observed(
            &denied_callback.sealed,
            &[(Stage::Catch, Outcome::Rejected(reason.into()))],
        );
    }
    Ok(())
}
