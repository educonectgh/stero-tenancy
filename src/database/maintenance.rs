//! Offline maintenance using transactionally applied native schema and data steps.

#[cfg(feature = "sqlite")]
use super::events::DatabaseChange;
use super::*;
use crate::persistent_registry::DatabaseOperation;
#[cfg(feature = "sqlite")]
use crate::persistent_registry::{
    DatabaseOutcome, Recorded, lock_offline_receipt, reserve_offline_receipt,
    settle_offline_receipt,
};
#[cfg(feature = "sqlite")]
use laravel::str::Uuid;
use std::pin::Pin;

mod native;
#[cfg(feature = "sqlite")]
pub(crate) use native::Steps;
pub use native::TenantMigrations;

/// A trusted schema or data step. Use only the supplied transaction. Native
/// commit, attachment, other connections and external effects are outside
/// this contract. Keep the declared operations and names stable after use.
pub type Step = for<'a, 'b> fn(
    &'a mut Transaction<'b>,
) -> Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>>;

/// A named reversible migration, applied in declaration order.
pub struct Migration {
    pub name: &'static str,
    pub up: Step,
    pub down: Step,
}

/// A named seeder, run once until a successful fresh operation
/// clears its history. Seed data and its history commit together.
pub struct Seeder {
    pub name: &'static str,
    pub run: Step,
}

/// An empty explicit selection is invalid.
pub enum Selection<'a> {
    Selected(&'a [TenantId]),
    AllCatalogTenants,
}

/// Server maintenance targets must identify exact registry observations, or
/// explicitly request every active allocation in the immutable configuration.
#[cfg(any(feature = "postgres", feature = "mysql"))]
#[cfg(feature = "sqlite")]
pub enum ServerSelection<'a> {
    Selected(&'a [RegistryRevision]),
    AllActiveAllocations,
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
#[cfg(feature = "sqlite")]
pub(super) async fn maintain_server_selection<T, F>(
    registry: &SqliteRegistry,
    allocations: &HashMap<TenantId, T>,
    selection: ServerSelection<'_>,
    maintain: F,
) -> laravel::Result<Vec<Report>>
where
    F: AsyncFn(&RegistryRevision) -> laravel::Result<Report>,
{
    registry.verifier().require_central()?;
    let mut targets = Vec::new();
    match selection {
        ServerSelection::Selected(expected) => {
            if expected.is_empty() {
                return Err(invalid("select at least one maintenance allocation"));
            }
            let mut seen = HashSet::new();
            for revision in expected {
                let tenant = revision.tenant_id();
                if !allocations.contains_key(tenant) || !seen.insert(tenant) {
                    return Err(invalid("invalid or duplicate maintenance allocation"));
                }
                registry.verify_current(revision).await?;
                targets.push(revision.clone());
            }
        }
        ServerSelection::AllActiveAllocations => {
            for record in registry.list().await? {
                if record.is_active() && allocations.contains_key(record.tenant_id()) {
                    targets.push(record.revision().clone());
                }
            }
        }
    }
    targets.sort_by_cached_key(|revision| revision.tenant_id().canonical_bytes());
    let mut reports = Vec::with_capacity(targets.len());
    for target in &targets {
        reports.push(maintain(target).await?);
    }
    Ok(reports)
}

/// Fresh reverses the declared migrations, clears their seed history and
/// reapplies the manifest in one transaction. Down steps own data removal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Migrate,
    Seed,
    RollbackLast,
    Fresh,
}

impl From<Operation> for DatabaseOperation {
    fn from(operation: Operation) -> Self {
        match operation {
            Operation::Migrate => Self::Migrate,
            Operation::Seed => Self::Seed,
            Operation::RollbackLast => Self::Rollback,
            Operation::Fresh => Self::Fresh,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Preview,
    Apply,
    ConfirmDestructive,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub tenant: TenantId,
    pub applied: bool,
    pub changes: Vec<Change>,
}

/// Internal adapter used by the fleet console; the trusted provisioner owns
/// allocation identity and driver-specific transaction semantics.
#[cfg(any(feature = "postgres", feature = "mysql"))]
#[cfg(feature = "sqlite")]
pub(crate) trait ServerLifecycle: Send + Sync + 'static {
    fn registry(&self) -> &Arc<SqliteRegistry>;
    fn has_allocation(&self, id: &TenantId) -> bool;
    fn maintain_fleet_target(
        &self,
        expected: &RegistryRevision,
        migrations: Steps<'_>,
        seeders: &[Seeder],
        operation: Operation,
        mode: Mode,
    ) -> impl Future<Output = laravel::Result<Report>> + Send;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Migrate(&'static str),
    Seed(&'static str),
    Rollback(&'static str),
    ClearSeedHistory,
}

#[derive(laravel::db::FromRow)]
struct History {
    owner: Vec<u8>,
    kind: i64,
    name: String,
    position: i64,
}

const LEDGER: &str = "tenancy_lab_maintenance";

#[cfg(feature = "sqlite")]
pub mod parallel;

/// Reuse normal ledger planning and observe settlement of the pool file transaction.
#[cfg(feature = "sqlite")]
pub(crate) async fn maintain_pool_file(
    registry: &SqliteRegistry,
    tenant: &TenantId,
    connection: &Connection,
    migrations: Steps<'_>,
    seeders: &[Seeder],
    operation: Operation,
    mode: Mode,
) -> laravel::Result<laravel::Result<Report>> {
    let plan = match Plan::fleet(migrations, seeders, operation, mode) {
        Ok(plan) => plan,
        Err(error) => {
            connection.close().await;
            return Ok(Err(error));
        }
    };
    if let Some(result) = plan
        .native_report(registry.verifier(), tenant, connection)
        .await
    {
        connection.close().await;
        return result;
    }
    observed_transaction(registry, connection, async |tx| {
        plan.tenant_report(tx, tenant).await
    })
    .await
}
#[cfg(any(feature = "postgres", feature = "mysql"))]
#[cfg(feature = "sqlite")]
pub(super) mod server_schema;
pub(super) mod snapshot;

// The caller holds the exclusive worker lock from preflight through settlement.
#[cfg(feature = "sqlite")]
pub(crate) async fn recorded_fleet<T>(
    registry: &SqliteRegistry,
    revisions: &[&RegistryRevision],
    operation: DatabaseOperation,
    propose_at_reservation: bool,
    work: impl AsyncFnOnce(&mut Transaction<'_>, &[Uuid]) -> laravel::Result<T>,
) -> laravel::Result<T> {
    registry.install_database_events().await?;
    let receipts = registry
        .transact(async |tx| {
            let mut receipts = Vec::with_capacity(revisions.len());
            for revision in revisions {
                registry.check_drained(tx, revision, true, None).await?;
                let id = reserve_offline_receipt(tx, revision, operation).await?;
                // Standalone vetoes roll back the reservation. Parallel
                // callers handle vetoes as per-target outcomes in each wave.
                if propose_at_reservation {
                    DatabaseChange::registered(revision, Some(id), operation)
                        .before()
                        .await?;
                }
                receipts.push(id);
            }
            Ok(receipts)
        })
        .await?;
    registry
        .transact(async |tx| {
            // Acquire SQLite's writer lock before checking the current selection.
            // Registry lifecycle changes must wait until native work has settled.
            lock_offline_receipt(tx, *receipts.first().ok_or(ScopeError::Conflict)?).await?;
            for (revision, receipt) in revisions.iter().zip(&receipts) {
                registry
                    .check_drained(tx, revision, true, Some(*receipt))
                    .await?;
            }
            work(tx, &receipts).await
        })
        .await
}

#[cfg(feature = "sqlite")]
pub(crate) async fn recorded_target(
    registry: &SqliteRegistry,
    expected: &RegistryRevision,
    operation: DatabaseOperation,
    run: impl AsyncFnOnce() -> laravel::Result<laravel::Result<Report>>,
) -> laravel::Result<(Uuid, laravel::Result<Report>)> {
    recorded_fleet(
        registry,
        &[expected],
        operation,
        true,
        async |tx, receipts| {
            let result = run().await;
            record_transaction_result(tx, receipts[0], &result).await?;
            Ok((receipts[0], result.flatten()))
        },
    )
    .await
}

#[cfg(feature = "sqlite")]
pub(crate) async fn observed_transaction<T>(
    registry: &SqliteRegistry,
    db: &Connection,
    work: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
) -> laravel::Result<laravel::Result<T>> {
    observed_verified(registry.verifier(), db, work).await
}

#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub(super) async fn observed_verified<T>(
    verifier: &AuthorityVerifier,
    db: &Connection,
    work: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
) -> laravel::Result<laravel::Result<T>> {
    let mut observer = None;
    let result = db
        .transaction(async |tx| {
            observer = Some(tx.observe());
            let result = work(tx).await?;
            verifier.require_central()?;
            Ok(result)
        })
        .await;
    db.close().await;
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(error)
            if observer.is_none_or(|observer| {
                observer.outcome() == Some(laravel::db::TransactionOutcome::RolledBack)
            }) =>
        {
            Ok(Err(error))
        }
        Err(error) => Err(error),
    }
}

#[cfg(feature = "sqlite")]
pub(crate) async fn record_transaction_result<T>(
    tx: &mut Transaction<'_>,
    receipt: Uuid,
    result: &laravel::Result<laravel::Result<T>>,
) -> laravel::Result<()> {
    let outcome = match result {
        Ok(Ok(_)) => Some(DatabaseOutcome::Succeeded),
        Ok(Err(_)) => None,
        Err(_) => Some(DatabaseOutcome::Unconfirmed),
    };
    settle_offline_receipt(tx, receipt, outcome).await
}

/// Settle each server allocation independently, using the same receipts as
/// parallel server maintenance. Preview never reserves a write receipt.
#[cfg(any(feature = "postgres", feature = "mysql"))]
#[cfg(feature = "sqlite")]
pub(super) async fn maintain_server_fleet_target(
    registry: &SqliteRegistry,
    expected: &RegistryRevision,
    migrations: Steps<'_>,
    seeders: &[Seeder],
    operation: Operation,
    mode: Mode,
    run: impl AsyncFnOnce(&Plan<'_>) -> laravel::Result<laravel::Result<Report>>,
) -> laravel::Result<Report> {
    let attempt = registry.verifier().attempt(
        crate::audit::Action::DatabaseMaintenance,
        Some(expected.tenant_id()),
        None,
    );
    let result = async {
        registry.verifier().require_central()?;
        let plan = Plan::fleet(migrations, seeders, operation, mode)?;
        let _exclusive = registry.lock_stopped_workers()?;
        if mode == Mode::Preview {
            return registry
                .while_drained(expected, true, None, async { run(&plan).await? })
                .await;
        }
        let (id, result) = recorded_target(registry, expected, operation.into(), async || {
            run(&plan).await
        })
        .await?;
        drop(_exclusive);
        let report = result?;
        DatabaseChange::registered(expected, Some(id), operation.into())
            .confirmed(&report)
            .await;
        Ok(report)
    }
    .await;
    attempt.finish(result)
}

#[cfg(feature = "sqlite")]
impl TenantDatabases {
    /// Use a fresh maintenance process with all durable workers stopped.
    /// Exact catalog revisions and a drained registry are required for every
    /// selected tenant. Each target commits independently. Stop on the first
    /// error and preview the ledgers before resuming.
    pub async fn maintain_sqlite(
        &self,
        selection: Selection<'_>,
        migrations: &[Migration],
        seeders: &[Seeder],
        operation: Operation,
        mode: Mode,
    ) -> laravel::Result<Vec<Report>> {
        let registry = self
            .fences
            .values()
            .next()
            .ok_or(ScopeError::Conflict)?
            .registry
            .legacy()?;
        let attempt =
            registry
                .verifier()
                .attempt(crate::audit::Action::DatabaseMaintenance, None, None);
        let result = async {
            registry.verifier().require_central()?;
            let plan = Plan::new(migrations, seeders, operation, mode)?;
            let mut tenants: Vec<_> = match selection {
                Selection::Selected(ids) if !ids.is_empty() => {
                    let unique = ids.iter().collect::<HashSet<_>>();
                    if unique.len() != ids.len() {
                        return Err(invalid("duplicate maintenance tenant"));
                    }
                    ids.iter().collect()
                }
                Selection::Selected(_) => {
                    return Err(invalid("select at least one maintenance tenant"));
                }
                Selection::AllCatalogTenants => self.names.keys().collect(),
            };
            tenants.sort_by_cached_key(|tenant| tenant.canonical_bytes());
            let _exclusive = registry.lock_stopped_workers()?;
            let mut targets = Vec::new();
            for tenant in tenants {
                let (fence, config) = self.sqlite_maintenance_target(tenant)?;
                registry.verify_current(&fence.revision).await?;
                if !registry.drain_status(tenant).await?.is_drained() {
                    return Err(RegistryError::DrainPending.into());
                }
                targets.push((fence, config));
            }
            let mut reports = Vec::new();
            let mut completed = Vec::new();
            let work = async {
                for (fence, config) in targets {
                    reports.push(
                        self.maintain_sqlite_locked(fence, config, &plan, None)
                            .await?,
                    );
                    completed.push(&fence.revision);
                }
                Ok::<_, laravel::Error>(())
            }
            .await;
            drop(_exclusive);
            for (expected, report) in completed.into_iter().zip(&reports) {
                DatabaseChange::registered(expected, None, operation.into())
                    .confirmed(report)
                    .await;
            }
            work?;
            Ok(reports)
        }
        .await;
        attempt.finish(result)
    }

    /// Maintain one exact SQLite allocation with a durable operation receipt.
    pub async fn maintain_sqlite_recorded(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
        migrations: &[Migration],
        seeders: &[Seeder],
        operation: Operation,
        mode: Mode,
    ) -> laravel::Result<Recorded<Report>> {
        let (fence, config) = self.sqlite_maintenance_target(expected.tenant_id())?;
        if &fence.revision != expected {
            return Err(RegistryError::StaleRevision.into());
        }
        let plan = Plan::new(migrations, seeders, operation, mode)?;
        plan.require_apply()?;
        fence
            .registry
            .legacy()?
            .record_database_operation(
                expected,
                id,
                operation.into(),
                self.maintain_sqlite_locked(fence, config, &plan, Some(id)),
            )
            .await
    }

    fn sqlite_maintenance_target(
        &self,
        tenant: &TenantId,
    ) -> laravel::Result<(&ResourceFence, ConnectionConfig)> {
        let name = self.names.get(tenant).ok_or(ScopeError::Conflict)?;
        let fence = self.fences.get(name).ok_or(ScopeError::Conflict)?;
        let registry = fence.registry.legacy()?;
        registry.verifier().require_central()?;
        self.verify_owned_file(name)?;
        let connection = self.manager.connection(name)?;
        let config = connection.configuration();
        let Source::Sqlite(options) = &config.source else {
            return Err(ScopeError::Conflict.into());
        };
        if options.in_memory || options.read_only || registry.is_registry_file(&options.filename)? {
            return Err(ScopeError::Conflict.into());
        }
        Ok((fence, config.clone()))
    }

    async fn maintain_sqlite_locked(
        &self,
        fence: &ResourceFence,
        config: ConnectionConfig,
        plan: &Plan<'_>,
        operation_id: Option<Uuid>,
    ) -> laravel::Result<Report> {
        let connection = self.manager.connect(config)?;
        let registry = fence.registry.legacy()?;
        let result = registry
            .while_drained(&fence.revision, true, operation_id, async {
                if operation_id.is_none() && plan.mode != Mode::Preview {
                    DatabaseChange::registered(&fence.revision, None, plan.operation.into())
                        .before()
                        .await?;
                }
                plan.execute(registry, fence.revision.tenant_id(), &connection)
                    .await
            })
            .await;
        connection.close().await;
        result
    }
}

/// Result of a central schema operation on the bound registry store.
#[derive(Debug, PartialEq, Eq)]
pub struct CentralReport {
    pub applied: bool,
    pub changes: Vec<Change>,
}

#[cfg(feature = "sqlite")]
impl SqliteRegistry {
    pub(crate) async fn confirm_central_fresh(
        &self,
        migrations: &[Migration],
        expected: &CentralReport,
    ) -> laravel::Result<CentralReport> {
        let attempt =
            self.verifier()
                .attempt(crate::audit::Action::DatabaseMaintenance, None, None);
        let result = async {
            let _guard = self.lock_stopped_workers()?;
            self.transact(async |tx| {
                let check = Plan::new(migrations, &[], Operation::Fresh, Mode::Preview)?;
                if check.run_steps(tx, &[]).await?.changes != expected.changes {
                    return Err(ScopeError::Conflict.into());
                }
                Plan::new(migrations, &[], Operation::Fresh, Mode::ConfirmDestructive)?
                    .run_steps(tx, &[])
                    .await
            })
            .await
        }
        .await;
        attempt.finish(result)
    }

    /// Maintain application-owned tables in the central SQLite store. Use a
    /// dedicated central grant and manifest. Reserve the registry and tenancy
    /// tables; central callbacks may only change application-owned objects.
    pub async fn maintain_central(
        &self,
        migrations: &[Migration],
        seeders: &[Seeder],
        operation: Operation,
        mode: Mode,
    ) -> laravel::Result<CentralReport> {
        let attempt =
            self.verifier()
                .attempt(crate::audit::Action::DatabaseMaintenance, None, None);
        let result = async {
            let plan = Plan::new(migrations, seeders, operation, mode)?;
            let _exclusive = self.lock_stopped_workers()?;
            self.transact(async |tx| plan.run_steps(tx, &[]).await)
                .await
        }
        .await;
        attempt.finish(result)
    }
}

pub struct Plan<'a> {
    native: Option<native::ScopedFiles<'a>>,
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    #[cfg(feature = "sqlite")]
    pub(super) schema: Option<server_schema::Task<'a>>,
    pub(super) reviewed: Option<&'a [Change]>,
    migrations: &'a [Migration],
    seeders: &'a [Seeder],
    pub(super) operation: Operation,
    pub(super) mode: Mode,
}

impl<'a> Plan<'a> {
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    #[cfg(feature = "sqlite")]
    pub(super) fn confirm_compaction(&mut self) {
        self.mode = Mode::ConfirmDestructive;
    }
    #[cfg(feature = "mysql")]
    pub(super) fn is_preview(&self) -> bool {
        self.mode == Mode::Preview
    }

    #[cfg(feature = "sqlite")]
    pub(super) fn require_apply(&self) -> laravel::Result<()> {
        if self.mode == Mode::Preview {
            return Err(invalid(
                "database event receipts require an apply operation",
            ));
        }
        Ok(())
    }
    #[cfg(feature = "mysql")]
    pub(super) fn preview(&self) -> Self {
        Self {
            native: self.native.clone(),
            mode: Mode::Preview,
            ..*self
        }
    }
    pub(super) fn new(
        migrations: &'a [Migration],
        seeders: &'a [Seeder],
        operation: Operation,
        mode: Mode,
    ) -> laravel::Result<Self> {
        validate_manifest(migrations.iter().map(|migration| migration.name))?;
        validate_manifest(seeders.iter().map(|seeder| seeder.name))?;
        if matches!(operation, Operation::RollbackLast | Operation::Fresh) && mode == Mode::Apply {
            return Err(invalid(
                "destructive maintenance requires explicit confirmation",
            ));
        }
        Ok(Self {
            native: None,
            #[cfg(any(feature = "postgres", feature = "mysql"))]
            #[cfg(feature = "sqlite")]
            schema: None,
            reviewed: None,
            migrations,
            seeders,
            operation,
            mode,
        })
    }

    #[cfg(feature = "sqlite")]
    pub(super) async fn execute(
        &self,
        registry: &SqliteRegistry,
        tenant: &TenantId,
        connection: &Connection,
    ) -> laravel::Result<Report> {
        self.execute_verified(registry.verifier(), tenant, connection)
            .await
    }

    #[cfg(any(feature = "sqlite", feature = "mysql"))]
    pub(crate) async fn execute_verified(
        &self,
        verifier: &crate::AuthorityVerifier,
        tenant: &TenantId,
        connection: &Connection,
    ) -> laravel::Result<Report> {
        if let Some(result) = self.native_report(verifier, tenant, connection).await {
            return result?;
        }
        Box::pin(connection.transaction(async |tx| {
            let report = self.server_report(tx, tenant).await?;
            verifier.require_central()?;
            Ok(report)
        }))
        .await
    }

    pub(super) async fn server_report(
        &self,
        tx: &mut Transaction<'_>,
        tenant: &TenantId,
    ) -> laravel::Result<Report> {
        #[cfg(any(feature = "postgres", feature = "mysql"))]
        #[cfg(feature = "sqlite")]
        if let Some(task) = self.schema {
            task.preflight(tx, self).await?;
        }
        let report = self.tenant_report(tx, tenant).await?;
        #[cfg(any(feature = "postgres", feature = "mysql"))]
        #[cfg(feature = "sqlite")]
        if let Some(task) = self.schema {
            task.verify(tx, self, &report).await?;
        }
        Ok(report)
    }

    async fn tenant_report(
        &self,
        tx: &mut Transaction<'_>,
        tenant: &TenantId,
    ) -> laravel::Result<Report> {
        if self.native.is_none()
            && !self.migrations.is_empty()
            && tx.schema().has_table("migrations").await?
        {
            return Err(invalid(
                "Review Laravel history before switching to reversible steps",
            ));
        }
        // Native seeds resume here after reading Laravel history and opening a transaction.
        if let Some(scoped) = &self.native {
            scoped.grant()?;
        }
        let CentralReport { applied, changes } =
            self.run_steps(tx, &tenant.canonical_bytes()).await?;
        Ok(Report {
            tenant: tenant.clone(),
            applied,
            changes,
        })
    }

    async fn run_steps(
        &self,
        tx: &mut Transaction<'_>,
        owner: &[u8],
    ) -> laravel::Result<CentralReport> {
        let exists = tx.schema().has_table(LEDGER).await?;
        let mut history = if exists {
            tx.query("SELECT owner, kind, name, position FROM tenancy_lab_maintenance ORDER BY kind, position")
                .select_as::<History>().await?
        } else {
            Vec::new()
        };
        let compact = history.iter().any(|row| row.kind == 2);
        if compact {
            snapshot::expand(&mut history, owner, self.migrations)?;
        }
        let changes = plan(
            owner,
            &history,
            self.migrations,
            self.seeders,
            self.operation,
        )?;
        if self.reviewed.is_some_and(|reviewed| reviewed != changes) {
            return Err(ScopeError::Conflict.into());
        }
        #[cfg(any(feature = "postgres", feature = "mysql"))]
        #[cfg(feature = "sqlite")]
        if matches!(self.schema, Some(server_schema::Task::Compact(..))) && !changes.is_empty() {
            return Err(ScopeError::Conflict.into());
        }
        if self.mode != Mode::Preview && !changes.is_empty() {
            if !exists {
                tx.schema()
                    .create(LEDGER, |table| {
                        table.binary("owner");
                        table.big_integer("kind");
                        table.string("name");
                        table.big_integer("position");
                        table.primary(["kind", "name"]);
                        table.unique(["kind", "position"]);
                    })
                    .await?;
            }
            if compact {
                snapshot::restore_rows(tx, &history).await?;
            }
            apply(tx, owner, self, &changes).await?;
        }
        Ok(CentralReport {
            applied: self.mode != Mode::Preview,
            changes,
        })
    }
}

fn invalid(message: &'static str) -> laravel::Error {
    Error::new(ErrorKind::InvalidInput, message).into()
}

fn validate_manifest(names: impl Iterator<Item = &'static str>) -> laravel::Result<()> {
    let mut seen = HashSet::new();
    for name in names {
        if !(1..=128).contains(&name.len())
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            || !seen.insert(name)
        {
            return Err(invalid("invalid or duplicate maintenance step"));
        }
    }
    Ok(())
}

fn plan(
    owner: &[u8],
    history: &[History],
    migrations: &[Migration],
    seeders: &[Seeder],
    operation: Operation,
) -> laravel::Result<Vec<Change>> {
    let mut migrated = 0;
    let mut seeded = HashSet::new();
    for row in history {
        let position = usize::try_from(row.position)?;
        let valid = match row.kind {
            0 if position == migrated
                && migrations
                    .get(position)
                    .is_some_and(|step| step.name == row.name) =>
            {
                migrated += 1;
                true
            }
            1 if seeders
                .get(position)
                .is_some_and(|step| step.name == row.name) =>
            {
                seeded.insert(row.name.as_str())
            }
            _ => false,
        };
        if !valid || row.owner != owner {
            return Err(invalid(
                "maintenance history conflicts with the catalog or manifest",
            ));
        }
    }

    let mut changes = Vec::new();
    match operation {
        Operation::Migrate => changes.extend(
            migrations[migrated..]
                .iter()
                .map(|step| Change::Migrate(step.name)),
        ),
        Operation::Seed => {
            if migrated != migrations.len() {
                return Err(invalid("apply pending migrations before seeding"));
            }
            changes.extend(
                seeders
                    .iter()
                    .filter(|step| !seeded.contains(step.name))
                    .map(|step| Change::Seed(step.name)),
            );
        }
        Operation::RollbackLast | Operation::Fresh => {
            let retain = if operation == Operation::Fresh {
                0
            } else {
                migrated.saturating_sub(1)
            };
            changes.extend(
                migrations[retain..migrated]
                    .iter()
                    .rev()
                    .map(|step| Change::Rollback(step.name)),
            );
            if operation == Operation::Fresh && !seeded.is_empty() {
                changes.push(Change::ClearSeedHistory);
            }
            if operation == Operation::Fresh {
                changes.extend(migrations.iter().map(|step| Change::Migrate(step.name)));
            }
        }
    }
    Ok(changes)
}

async fn apply(
    tx: &mut Transaction<'_>,
    owner: &[u8],
    plan: &Plan<'_>,
    changes: &[Change],
) -> laravel::Result<()> {
    let (migrations, seeders) = (plan.migrations, plan.seeders);
    for change in changes {
        let (kind, name, position, run) = match *change {
            Change::Migrate(name) => {
                let (position, step) = migrations
                    .iter()
                    .enumerate()
                    .find(|(_, step)| step.name == name)
                    .ok_or(ScopeError::Conflict)?;
                (0i64, name, position, step.up)
            }
            Change::Seed(name) => {
                if let Some(scoped) = &plan.native {
                    scoped.grant()?;
                }
                let (position, step) = seeders
                    .iter()
                    .enumerate()
                    .find(|(_, step)| step.name == name)
                    .ok_or(ScopeError::Conflict)?;
                (1, name, position, step.run)
            }
            Change::Rollback(name) => {
                let step = migrations
                    .iter()
                    .find(|step| step.name == name)
                    .ok_or(ScopeError::Conflict)?;
                (step.down)(tx).await?;
                laravel::db::query!(
                    tx,
                    "DELETE FROM tenancy_lab_maintenance WHERE kind = 0 AND name = {name}"
                )
                .statement()
                .await?;
                continue;
            }
            Change::ClearSeedHistory => {
                tx.query("DELETE FROM tenancy_lab_maintenance WHERE kind = 1")
                    .statement()
                    .await?;
                continue;
            }
        };
        run(tx).await?;
        let position = i64::try_from(position)?;
        laravel::db::query!(tx,
            "INSERT INTO tenancy_lab_maintenance (owner, kind, name, position) VALUES ({owner}, {kind}, {name}, {position})",
        )
        .statement()
        .await?;
    }
    Ok(())
}
