//! Standalone, ID-only jobs on a dedicated Laravel queue connection.

mod driver;
pub(crate) mod replay;
#[cfg(feature = "sqlite")]
mod sqlite;
#[cfg(feature = "sqlite")]
pub use sqlite::SqliteTransport;

use std::{
    collections::HashMap,
    future::Future,
    io,
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use laravel::{
    container::Inject,
    crypt::Encrypter,
    queue::{Attempt, Driver, JobId, Middleware, Next, Queueable, dispatch, job},
};
use serde::{Deserialize, Serialize};

use crate::{
    ScopeError, TenantId,
    durable::{DurableAuthority, run_durable_tenant},
    resources::monitoring::{AttemptState, EventKind, Monitor},
    run_central,
};

pub use driver::{GuardedDriver, GuardedReservation};

const MAX_SEALED_BYTES: usize = 32 * 1024;
const MAX_IDS: usize = 16;

fn rejected() -> laravel::Error {
    io::Error::other("ID-only queue job rejected").into()
}

fn now() -> laravel::Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

fn random_id() -> laravel::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(uuid::Builder::from_random_bytes(bytes)
        .into_uuid()
        .to_string())
}

/// Dedicated queue keys supplied by the application's secret store.
/// Distribute the new verification key to all consumers before switching producers.
pub struct QueueKeys {
    active: String,
    keys: HashMap<String, (Encrypter, Option<i64>)>,
}

impl QueueKeys {
    pub fn new(active_id: String, key: Encrypter) -> laravel::Result<Self> {
        let mut keys = Self {
            active: active_id.clone(),
            keys: HashMap::new(),
        };
        keys.insert(active_id, key, None)?;
        Ok(keys)
    }

    /// Accept an old (or pre-staged new) key only until this UTC Unix second.
    /// Omit revoked keys on every worker and restart those workers to cut off admission.
    pub fn accept_until(
        mut self,
        id: String,
        key: Encrypter,
        unix_second: i64,
    ) -> laravel::Result<Self> {
        self.insert(id, key, Some(unix_second))?;
        Ok(self)
    }

    fn insert(&mut self, id: String, key: Encrypter, expires: Option<i64>) -> laravel::Result<()> {
        if id.is_empty()
            || id.len() > 64
            || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || self.keys.contains_key(&id)
        {
            return Err(rejected());
        }
        self.keys.insert(id, (key, expires));
        Ok(())
    }

    fn open(&self, id: &str, seal: &str, time: i64) -> Option<Envelope> {
        let (key, expires) = self.keys.get(id)?;
        if expires.is_some_and(|until| time >= until) || seal.len() > MAX_SEALED_BYTES {
            return None;
        }
        let envelope: Envelope = key.decrypt(seal).ok()?;
        (envelope.key == id && time < envelope.expires).then_some(envelope)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JobScope {
    Tenant,
    Central,
}

/// Values available only after this delivery passes admission.
#[derive(Clone)]
pub struct JobInput {
    pub dispatch_id: String,
    pub ids: Vec<TenantId>,
}

type Handler = Arc<
    dyn Fn(JobInput) -> Pin<Box<dyn Future<Output = laravel::Result<()>> + Send>> + Send + Sync,
>;

/// An exact, revision-bound batch member. None explicitly selects central scope.
pub struct BatchMember<'a> {
    pub owner: Option<&'a crate::persistent_registry::RegistryRevision>,
    pub operation: &'a str,
    pub ids: &'a [TenantId],
}

struct Operation {
    unique: bool,
    failed: Option<Handler>,
    scope: JobScope,
    steps: Vec<Handler>,
}

enum ListenerError {
    Handler,
    Registry(laravel::Error),
}

/// Internal dispatch adapters use this when retry requires reconciliation.
#[derive(Debug)]
pub(crate) struct TerminalHandlerError;
impl std::fmt::Display for TerminalHandlerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ID-only queue operation requires reconciliation")
    }
}
impl std::error::Error for TerminalHandlerError {}

impl ListenerError {
    fn from_handler(error: laravel::Error) -> Self {
        if error.is::<TerminalHandlerError>() {
            Self::Registry(error)
        } else {
            Self::Handler
        }
    }
}

#[derive(Serialize, Deserialize)]
enum Target {
    Tenant { id: Vec<u8>, revision: i64 },
    Central,
}

impl Target {
    fn scope(&self) -> JobScope {
        match self {
            Self::Tenant { .. } => JobScope::Tenant,
            Self::Central => JobScope::Central,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    version: u8,
    dispatch: String,
    store: String,
    connection: String,
    queue: String,
    key: String,
    expires: i64,
    target: Target,
    operation: String,
    #[serde(default)]
    unique: bool,
    #[serde(default = "single_step")]
    steps: usize,
    ids: Vec<Vec<u8>>,
}

fn single_step() -> usize {
    1
}

/// Trusted queue configuration. Bind the same service to the Laravel container
/// and to the guard on the dedicated connection. Register only operations the
/// application authorizes its dispatch call sites to request. Handlers must
/// enforce any application-specific policy and make retried effects idempotent.
pub struct IdQueue {
    authority: Arc<DurableAuthority>,
    keys: QueueKeys,
    connection: String,
    queue: String,
    operations: HashMap<String, Operation>,
    bootstrap: Option<Arc<crate::lifecycle::Pipeline>>,
    monitor: Option<Arc<Monitor>>,
}

impl IdQueue {
    #[allow(dead_code)]
    pub(crate) fn listen_sync<F, Fut>(
        &mut self,
        kind: &'static str,
        permit: impl Fn(
            crate::persistent_registry::sync::GlobalId,
            &crate::persistent_registry::RegistryRevision,
        ) -> bool
        + Send
        + Sync
        + 'static,
        apply: F,
    ) -> laravel::Result<()>
    where
        F: Fn(
                crate::persistent_registry::sync::GlobalId,
                crate::persistent_registry::sync::Delivery,
            ) -> Fut
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = laravel::Result<()>> + Send + 'static,
    {
        crate::persistent_registry::sync::listen(self, self.authority.clone(), kind, permit, apply)
    }

    pub(crate) fn sync_registry(&self) -> &crate::durable::RegistryHandle {
        self.authority.registry()
    }

    pub(crate) fn sync_pipeline(&self) -> Option<Arc<crate::lifecycle::Pipeline>> {
        self.bootstrap.clone()
    }

    pub fn new(
        authority: DurableAuthority,
        keys: QueueKeys,
        connection: String,
        queue: String,
    ) -> laravel::Result<Self> {
        if connection.is_empty() || connection == "sync" || queue.is_empty() {
            return Err(rejected());
        }
        Ok(Self {
            authority: Arc::new(authority),
            keys,
            connection,
            queue,
            operations: HashMap::new(),
            bootstrap: None,
            monitor: None,
        })
    }

    /// Record admitted handler attempts in the monitor bound to this registry.
    pub fn with_monitor(mut self, monitor: Arc<Monitor>) -> laravel::Result<Self> {
        monitor.check_registry(self.authority.registry())?;
        self.monitor = Some(monitor);
        Ok(self)
    }

    /// Register the same operation on producer and worker before sharing
    /// the queue. Supply only identifiers and reload data inside the job.
    ///
    /// ```
    /// use stero_tenancy::{TenantId, queue::{IdQueue, JobScope}};
    /// use std::time::Duration;
    ///
    /// fn register(queue: &mut IdQueue) -> laravel::Result<()> {
    ///     queue.register("orders.refresh", JobScope::Tenant, |input| async move {
    ///         let tenant = stero_tenancy::current_tenant()?;
    ///         // Load input.ids through the authorized tenant repository here.
    ///         Ok(())
    ///     })
    /// }
    ///
    /// async fn enqueue(queue: &IdQueue, orders: &[TenantId]) -> laravel::Result<()> {
    ///     queue.dispatch_tenant("orders.refresh", orders, Duration::from_secs(60)).await?;
    ///     Ok(())
    /// }
    /// ```
    pub fn register<F, Fut>(
        &mut self,
        name: &str,
        scope: JobScope,
        handler: F,
    ) -> laravel::Result<()>
    where
        F: Fn(JobInput) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = laravel::Result<()>> + Send + 'static,
    {
        if name.is_empty() || name.len() > 128 || self.operations.contains_key(name) {
            return Err(rejected());
        }
        self.operations.insert(
            name.to_owned(),
            Operation {
                failed: None,
                unique: false,
                scope,
                steps: vec![Arc::new(move |input| Box::pin(handler(input)))],
            },
        );
        Ok(())
    }

    /// Apply the same ordered bootstrap and reverse cleanup as HTTP on every
    /// tenant attempt. Central jobs never run tenant bootstrappers.
    pub fn bootstrap(&mut self, pipeline: crate::lifecycle::Pipeline) -> laravel::Result<()> {
        if self.bootstrap.is_some() || !pipeline.belongs_to(self.authority.registry().verifier()?) {
            return Err(rejected());
        }
        self.bootstrap = Some(Arc::new(pipeline));
        Ok(())
    }

    /// Append an ordered listener. Use a versioned operation name and change
    /// it when changing the plan. Make effects idempotent by dispatch + step.
    pub fn then<F, Fut>(&mut self, name: &str, handler: F) -> laravel::Result<()>
    where
        F: Fn(JobInput) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = laravel::Result<()>> + Send + 'static,
    {
        let operation = self.operations.get_mut(name).ok_or_else(rejected)?;
        if operation.scope != JobScope::Tenant || operation.steps.len() >= 32 {
            return Err(rejected());
        }
        operation
            .steps
            .push(Arc::new(move |input| Box::pin(handler(input))));
        Ok(())
    }

    /// Application failure on the final configured attempt only. Admission,
    /// quarantine and transport errors must never execute tenant callbacks.
    pub fn on_exhausted<F, Fut>(&mut self, name: &str, handler: F) -> laravel::Result<()>
    where
        F: Fn(JobInput) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = laravel::Result<()>> + Send + 'static,
    {
        let op = self.operations.get_mut(name).ok_or_else(rejected)?;
        if op.failed.is_some() {
            return Err(rejected());
        }
        op.failed = Some(Arc::new(move |input| Box::pin(handler(input))));
        Ok(())
    }

    async fn attempt_steps(
        &self,
        operation: &Operation,
        input: JobInput,
        attempt: u32,
    ) -> Result<(), ListenerError> {
        let result = self.listeners(operation, input.clone()).await;
        if operation.scope == JobScope::Tenant && matches!(result, Err(ListenerError::Handler)) {
            self.authority
                .require_settled_execution()
                .await
                .map_err(ListenerError::Registry)?;
        }
        if attempt == 2
            && matches!(result, Err(ListenerError::Handler))
            && let Some(failed) = &operation.failed
        {
            match operation.scope {
                JobScope::Central => self
                    .authority
                    .registry()
                    .verifier()
                    .map_err(ListenerError::Registry)?
                    .require_central()
                    .map_err(|e| ListenerError::Registry(e.into()))?,
                JobScope::Tenant => (),
            }
            failed(input)
                .await
                .map_err(|_| ListenerError::Registry(rejected()))?;
        }
        result
    }

    async fn listeners(&self, operation: &Operation, input: JobInput) -> Result<(), ListenerError> {
        if operation.steps.len() == 1 {
            return (operation.steps[0])(input)
                .await
                .map_err(ListenerError::from_handler);
        }
        for (index, step) in operation.steps.iter().enumerate() {
            // Registration caps the plan at 32 steps.
            let index = index as i64;
            if self
                .completed(&input.dispatch_id, index, false)
                .await
                .map_err(ListenerError::Registry)?
            {
                continue;
            }
            step(input.clone())
                .await
                .map_err(ListenerError::from_handler)?;
            self.completed(&input.dispatch_id, index, true)
                .await
                .map_err(ListenerError::Registry)?;
        }
        Ok(())
    }

    pub fn guard<D: Driver>(self: &Arc<Self>, driver: D) -> GuardedDriver<D> {
        GuardedDriver {
            service: self.clone(),
            driver,
        }
    }

    /// Deduplicate by operation, revision and ordered IDs until the first
    /// reservation's signed deadline. Register identically on every worker.
    pub fn unique_until_expiry(&mut self, name: &str) -> laravel::Result<()> {
        let operation = self.operations.get_mut(name).ok_or_else(rejected)?;
        if operation.unique {
            return Err(rejected());
        }
        operation.unique = true;
        Ok(())
    }

    /// Preflight a bounded group under central authority. Authorize the entire
    /// composition before sending any member. Each native send has its own
    /// outcome and after-commit behavior. The group is not atomic.
    pub async fn dispatch_batch(
        &self,
        members: &[BatchMember<'_>],
        lifetime: Duration,
        authorize: impl FnOnce(&[BatchMember<'_>]) -> bool,
    ) -> laravel::Result<Vec<laravel::Result<JobId>>> {
        let registry = self.authority.registry();
        registry.verifier()?.require_central()?;
        if members.is_empty()
            || members.len() > 128
            || lifetime.as_secs() == 0
            || !authorize(members)
        {
            return Err(rejected());
        }
        let mut jobs = Vec::with_capacity(members.len());
        for member in members {
            let target = match member.owner {
                None => Target::Central,
                Some(owner) => {
                    registry.verify_current(owner).await?;
                    Target::Tenant {
                        id: owner.tenant_id().canonical_bytes(),
                        revision: owner.number(),
                    }
                }
            };
            jobs.push(self.prepare(target, member.operation, member.ids, lifetime)?);
        }
        let mut results = Vec::with_capacity(members.len());
        for job in jobs {
            registry.verifier()?.require_central()?;
            results.push(self.send_prepared(job).await);
        }
        Ok(results)
    }

    pub async fn dispatch_tenant(
        &self,
        operation: &str,
        ids: &[TenantId],
        lifetime: Duration,
    ) -> laravel::Result<JobId> {
        let revision = self.authority.dispatch_revision().await?;
        self.send(
            Target::Tenant {
                id: revision.tenant_id().canonical_bytes(),
                revision: revision.number(),
            },
            operation,
            ids,
            lifetime,
        )
        .await
    }

    pub async fn dispatch_central(
        &self,
        operation: &str,
        ids: &[TenantId],
        lifetime: Duration,
    ) -> laravel::Result<JobId> {
        self.authority.registry().verifier()?.require_central()?;
        self.send(Target::Central, operation, ids, lifetime).await
    }

    async fn send(
        &self,
        target: Target,
        operation: &str,
        ids: &[TenantId],
        lifetime: Duration,
    ) -> laravel::Result<JobId> {
        self.send_prepared(self.prepare(target, operation, ids, lifetime)?)
            .await
    }

    fn prepare(
        &self,
        target: Target,
        operation: &str,
        ids: &[TenantId],
        lifetime: Duration,
    ) -> laravel::Result<EnvelopeJob> {
        let registered = self.operation(operation, target.scope())?;
        let steps = registered.steps.len();
        let expires = now()?
            .checked_add(lifetime.as_secs().try_into()?)
            .ok_or_else(rejected)?;
        if lifetime.as_secs() == 0 || ids.len() > MAX_IDS {
            return Err(rejected());
        }
        let envelope = Envelope {
            version: 1,
            dispatch: random_id()?,
            store: self.authority.registry().store_id().to_owned(),
            connection: self.connection.clone(),
            queue: self.queue.clone(),
            key: self.keys.active.clone(),
            expires,
            target,
            operation: operation.to_owned(),
            unique: registered.unique,
            steps,
            ids: ids.iter().map(TenantId::canonical_bytes).collect(),
        };
        let sealed = self.keys.keys[&envelope.key].0.encrypt(&envelope)?;
        if sealed.len() > MAX_SEALED_BYTES {
            return Err(rejected());
        }
        Ok(EnvelopeJob {
            key: envelope.key,
            sealed,
            receipt: String::new(),
        })
    }

    async fn send_prepared(&self, job: EnvelopeJob) -> laravel::Result<JobId> {
        dispatch(job)
            .on_connection(&self.connection)
            .on_queue(&self.queue)
            .await?
            .ok_or_else(rejected)
    }

    fn operation(&self, name: &str, scope: JobScope) -> laravel::Result<&Operation> {
        self.operations
            .get(name)
            .filter(|op| op.scope == scope)
            .ok_or_else(rejected)
    }

    fn open(&self, key: &str, seal: &str, time: i64) -> laravel::Result<Envelope> {
        let envelope = self.keys.open(key, seal, time).ok_or_else(rejected)?;
        if envelope.version != 1
            || envelope.store != self.authority.registry().store_id()
            || envelope.connection != self.connection
            || envelope.queue != self.queue
            || envelope.ids.len() > MAX_IDS
        {
            return Err(rejected());
        }
        let registered = self.operation(&envelope.operation, envelope.target.scope())?;
        if registered.unique != envelope.unique || registered.steps.len() != envelope.steps {
            return Err(rejected());
        }
        Ok(envelope)
    }

    async fn monitor_attempt(&self, scope: JobScope, id: JobId, attempt: u32, state: AttemptState) {
        if let Some(monitor) = &self.monitor {
            let event = EventKind::Job { id, attempt, state };
            let _ = match scope {
                JobScope::Tenant => monitor.record_tenant(event).await,
                JobScope::Central => monitor.record_central(event),
            };
        }
    }

    async fn execute(
        &self,
        job: EnvelopeJob,
        native: JobId,
        attempt: u32,
    ) -> laravel::Result<laravel::Result<()>> {
        let envelope = self.open(&job.key, &job.sealed, now()?)?;
        // A missing or reused receipt must fail even on an unguarded worker.
        self.begin(&envelope.dispatch, native, attempt, &job.receipt)
            .await?;
        let operation = self.operation(&envelope.operation, envelope.target.scope())?;
        let input = JobInput {
            dispatch_id: envelope.dispatch.clone(),
            ids: envelope
                .ids
                .iter()
                .map(|id| TenantId::from_canonical_bytes(id))
                .collect::<Result<_, _>>()?,
        };
        let work = async {
            self.monitor_attempt(operation.scope, native, attempt, AttemptState::Started)
                .await;
            let outcome = self.attempt_steps(operation, input, attempt).await;
            let state = if outcome.is_ok() {
                AttemptState::HandlerSucceeded
            } else {
                AttemptState::HandlerFailed
            };
            self.monitor_attempt(operation.scope, native, attempt, state)
                .await;
            outcome
        };
        let outcome = match envelope.target {
            Target::Central => run_central(self.authority.grant_central()?, work).await?,
            Target::Tenant { id, revision } => {
                let id = TenantId::from_canonical_bytes(&id)?;
                let grant = run_central(self.authority.grant_central()?, async {
                    let candidate = self.authority.observe(&id).await?;
                    if candidate.revision().number() != revision {
                        return Err(rejected());
                    }
                    Ok(self.authority.authorize(candidate)?)
                })
                .await??;
                // Preserve the distinction between a handler error and an
                // admission/lease failure. Only the former is retryable.
                run_durable_tenant(grant, async {
                    match &self.bootstrap {
                        Some(pipeline) => pipeline.run_current(work).await,
                        None => Ok(work.await),
                    }
                })
                .await?
            }
        };
        match outcome {
            Ok(()) => Ok(Ok(())),
            Err(ListenerError::Registry(error)) => Err(error),
            Err(ListenerError::Handler) => {
                self.mark_retryable(&envelope.dispatch, native, attempt, &job.receipt)
                    .await?;
                // Application errors may contain secrets. Never persist them.
                Ok(Err(io::Error::other("ID-only queue handler failed").into()))
            }
        }
    }
}

#[derive(Queueable)]
struct EnvelopeJob {
    key: String,
    sealed: String,
    receipt: String,
}

/// Laravel job middleware for ID-only jobs. Reject inherited tenant or
/// central scope and check again after the attempt, including handler errors.
/// This grants no authority. Laravel restores models before middleware and
/// runs failure hooks and workflow callbacks separately. Keep model data off
/// the wire and independently admit each handler and callback.
pub struct CleanWorker;

impl Middleware for CleanWorker {
    async fn handle(self, attempt: &Attempt, next: Next) -> laravel::Result<()> {
        if crate::current_tenant() != Err(ScopeError::Missing) {
            attempt.fail(rejected());
            return Ok(());
        }
        let outcome = next.run().await;
        if crate::current_tenant() != Err(ScopeError::Missing) {
            attempt.fail(rejected());
            return Ok(());
        }
        outcome
    }
}

#[job(name = "rust-tenancy.id-only.v1", tries = 2)]
impl EnvelopeJob {
    fn middleware(&self) -> CleanWorker {
        CleanWorker
    }

    async fn handle(self, attempt: &Attempt, queue: Inject<Arc<IdQueue>>) -> laravel::Result<()> {
        match queue.execute(self, attempt.id(), attempt.number()).await {
            Ok(outcome) => outcome,
            Err(_) => {
                attempt.fail(rejected());
                Ok(())
            }
        }
    }
}
