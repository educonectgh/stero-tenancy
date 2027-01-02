//! Register only in the trusted operator application.
pub(crate) mod commands;
use super::{
    DurableAuthority, DurableCandidate,
    execution::{FailurePolicy, Outcome, Selection},
    run_durable_tenant,
};
#[cfg(feature = "sqlite")]
use crate::persistent_registry::fleet::{Pool, Provisioner};
use crate::{ScopeError, TenantId, run_central};
use laravel::{
    Result,
    console::{Console, PromptError, clap},
};
use std::{
    collections::HashSet,
    pin::Pin,
    sync::{Arc, atomic::AtomicBool},
};

type Task<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;
#[cfg(feature = "sqlite")]
type ExpiryService =
    Box<dyn Fn(Arc<crate::persistent_registry::SqliteRegistry>, bool) -> Task<u64> + Send + Sync>;
#[cfg(feature = "sqlite")]
use crate::database::maintenance::{Migration, Seeder};
use crate::database::maintenance::{Mode, Operation, Report, TenantMigrations};
#[cfg(feature = "sqlite")]
use crate::persistent_registry::fleet::{SqliteFiles, SqliteTemplate};
struct MaintenanceRequest {
    operation: Operation,
    mode: Mode,
    #[cfg(feature = "sqlite")]
    command: String,
    args: Vec<String>,
    pending: bool,
}
type TenantMaintenance = Box<
    dyn Fn(
            Vec<TenantId>,
            bool,
            MaintenanceRequest,
            Arc<dyn Operator>,
        ) -> Task<Vec<(TenantId, Result<Report>)>>
        + Send
        + Sync,
>;

/// The application validates the complete argument vector and authorizes
/// the command before any dispatch. Return only operator-safe output.
pub trait Operator: Send + Sync + 'static {
    fn permit(&self, command: &str, args: &[String], tenant: Option<&TenantId>) -> bool;
    fn invoke(&self, command: String, args: Vec<String>) -> Task<CommandOutput>;
}

pub struct CommandOutput {
    pub code: u8,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    fn report(&self, console: &mut Console, target: &str) {
        for line in self.stdout.lines() {
            console.line(format!("{target}: {line}"));
        }
        for line in self.stderr.lines() {
            console.error(format!("{target}: {line}"));
        }
        console.line(format!("{target} {}", self.code));
    }
}

pub struct FleetConsole {
    #[cfg(feature = "postgres")]
    rls: Option<(laravel::db::Connection, Vec<String>)>,
    #[cfg(feature = "sqlite")]
    purge: Option<ExpiryService>,
    migrations: Option<TenantMaintenance>,
    #[cfg(feature = "sqlite")]
    central_steps: Option<Vec<Migration>>,
    lifecycle_conflict: bool,
    refill: Option<Box<dyn Fn() -> Task<u32> + Send + Sync>>,
    link: Option<Box<dyn Fn(TenantId) -> Task<()> + Send + Sync>>,
    issuer: DurableAuthority,
    operator: Arc<dyn Operator>,
    pending: Option<Box<dyn Fn() -> Task<Vec<TenantId>> + Send + Sync>>,
}

impl FleetConsole {
    pub fn new(issuer: DurableAuthority, operator: Arc<dyn Operator>) -> Self {
        Self {
            #[cfg(feature = "postgres")]
            rls: None,
            #[cfg(feature = "sqlite")]
            purge: None,
            migrations: None,
            #[cfg(feature = "sqlite")]
            central_steps: None,
            lifecycle_conflict: false,
            issuer,
            operator,
            pending: None,
            refill: None,
            link: None,
        }
    }
    /// Bind a trusted set of allocations, each pinned to its own revision and
    /// operation ID. A retry must reuse the original operation identifiers.
    pub fn native_migrations<P: crate::persistent_registry::fleet::NativeMaintenance>(
        admission: crate::durable::NativeAdmission,
        operator: Arc<dyn Operator>,
        targets: Vec<(
            crate::persistent_registry::RegistryRevision,
            laravel::str::Uuid,
        )>,
        steps: Arc<TenantMigrations>,
        backend: impl Fn(&crate::durable::NativeAdmission, &TenantId) -> Result<P>
        + Send
        + Sync
        + 'static,
    ) -> Result<Self> {
        use crate::database::maintenance::Plan;
        use crate::persistent_registry::{Recorded, fleet::NativePool};
        let mut owners = HashSet::new();
        let mut operations = HashSet::new();
        if targets.is_empty()
            || targets.iter().any(|(rev, op)| {
                op.is_nil()
                    || rev.store_id() != admission.registry().store_id()
                    || !owners.insert(rev.tenant_id())
                    || !operations.insert(*op)
            })
        {
            return Err(ScopeError::Conflict.into());
        }
        steps.validate(Operation::Migrate, false)?;
        let mut console = Self::new(admission.runtime(), operator);
        let pending = admission.registry().clone();
        console.pending = Some(Box::new(move || {
            let registry = pending.clone();
            Box::pin(async move {
                Ok(registry
                    .pending_tenants()
                    .await?
                    .into_iter()
                    .filter(|row| {
                        !matches!(
                            row.state(),
                            crate::persistent_registry::native::NativePendingState::Published
                                | crate::persistent_registry::native::NativePendingState::Cleaned
                                | crate::persistent_registry::native::NativePendingState::Cancelled
                        )
                    })
                    .map(|row| row.tenant_id().clone())
                    .collect())
            })
        }));
        let backend = Arc::new(backend);
        console.migrations = Some(Box::new(move |ids, all, request, operator| {
            let admission = admission.clone();
            let steps = steps.clone();
            let backend = backend.clone();
            let mut selected = targets.clone();
            Box::pin(async move {
                if request.pending
                    || request.operation != Operation::Migrate
                    || !matches!(request.mode, Mode::Apply | Mode::Preview)
                {
                    return Err(ScopeError::Conflict.into());
                }
                if !all {
                    let wanted: HashSet<_> = ids.iter().collect();
                    selected.retain(|(rev, _)| wanted.contains(rev.tenant_id()));
                    if wanted.len() != ids.len()
                        || selected.len() != ids.len()
                        || selected.is_empty()
                    {
                        return Err(ScopeError::Conflict.into());
                    }
                }
                selected.sort_by_cached_key(|(rev, _)| rev.tenant_id().canonical_bytes());
                let mut plans = Vec::new();
                for (rev, op) in &selected {
                    let id = rev.tenant_id();
                    admission.registry().verify_current(rev).await?;
                    let local = admission.issuer().verifier().snapshot_tenant(id)?;
                    let steps = steps.for_target(admission.issuer(), id)?;
                    let plan = Plan::fleet(steps, &[], Operation::Migrate, request.mode)?;
                    if !operator.permit("migrate", &request.args, Some(id)) {
                        return Err(crate::provider::central::InstallError::MigrationAccess.into());
                    }
                    plans.push((rev, *op, local, plan));
                }
                let mut pools = Vec::new();
                for (rev, _) in &selected {
                    let id = rev.tenant_id();
                    let pool = NativePool::open(&admission, backend(&admission, id)?)?;
                    pool.published(id).await?;
                    pools.push(pool);
                }
                let mut results = Vec::new();
                for ((rev, op, local, plan), pool) in plans.into_iter().zip(pools) {
                    let id = rev.tenant_id().clone();
                    admission.issuer().grant_tenant(local)?;
                    if request.mode == Mode::Preview {
                        results.push((id.clone(), pool.preview_migration(&id, &plan).await));
                        continue;
                    }
                    let report =
                        pool.apply_migration(rev, op, &plan)
                            .await
                            .map(|record| match record {
                                Recorded::Completed(report) => report,
                                Recorded::AlreadyCompleted => Report {
                                    tenant: id.clone(),
                                    applied: false,
                                    changes: vec![],
                                },
                            });
                    results.push((id, report));
                }
                Ok(results)
            })
        }));
        Ok(console)
    }

    /// Register the central expired-token service. No application arguments
    /// can supply a cutoff or an alternative store.
    #[cfg(feature = "sqlite")]
    pub fn with_expiry_service<F, Fut>(mut self, service: F) -> Self
    where
        F: Fn(Arc<crate::persistent_registry::SqliteRegistry>, bool) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<u64>> + Send + 'static,
    {
        self.purge = Some(Box::new(move |registry, preview| {
            Box::pin(service(registry, preview))
        }));
        self
    }

    #[cfg(feature = "postgres")]
    pub fn with_rls(
        mut self,
        admin: laravel::db::Connection,
        schema: &crate::database::SharedSchema,
    ) -> Self {
        self.rls = Some((admin, schema.policy_statements()));
        self
    }

    #[cfg(feature = "sqlite")]
    pub fn with_migrations<T: SqliteTemplate>(
        self,
        pool: Arc<Pool<SqliteFiles<T>>>,
        tenant: Vec<Migration>,
        central: Vec<Migration>,
    ) -> Self {
        self.with_lifecycle(pool, tenant, vec![], central)
    }
    /// Register the pool's trusted offline maintenance manifests.
    /// Mixing SQLite and server adapters disables lifecycle commands.
    #[cfg(feature = "sqlite")]
    pub fn with_lifecycle<T: SqliteTemplate>(
        mut self,
        pool: Arc<Pool<SqliteFiles<T>>>,
        tenant: impl Into<TenantMigrations>,
        seeders: Vec<Seeder>,
        central: Vec<Migration>,
    ) -> Self {
        if !self
            .issuer
            .registry()
            .legacy()
            .is_ok_and(|store| pool.belongs_to(store))
            || (self.migrations.is_some() && self.central_steps.is_none())
        {
            self.lifecycle_conflict = true;
            return self;
        }
        self.central_steps = Some(central);
        let steps = Arc::<TenantMigrations>::new(tenant.into());
        let issuer = self.issuer.authority.clone();
        let seeders = Arc::new(seeders);
        self.migrations = Some(Box::new(move |ids, all, request, operator| {
            let issuer = issuer.clone();
            let steps = steps.clone();
            let seeders = seeders.clone();
            let pool = pool.clone();
            Box::pin(async move {
                if request.operation == Operation::Seed && seeders.is_empty() {
                    return Err(ScopeError::Conflict.into());
                }
                steps.validate(request.operation, request.pending)?;
                let mut targets = pool.migration_targets(request.pending).await?;
                if !all {
                    let wanted: HashSet<_> = ids.iter().collect();
                    targets.retain(|id| wanted.contains(id));
                    if ids.len() != wanted.len() || targets.len() != ids.len() {
                        return Err(ScopeError::Conflict.into());
                    }
                }
                let plans = targets
                    .iter()
                    .map(|id| steps.for_target(&issuer, id))
                    .collect::<Result<Vec<_>>>()?;
                // Authorize all options and targets before touching any allocation.
                if targets.is_empty()
                    || targets
                        .iter()
                        .any(|id| !operator.permit(&request.command, &request.args, Some(id)))
                {
                    return Err(ScopeError::Conflict.into());
                }
                let mut results = Vec::new();
                for (id, plan) in targets.into_iter().zip(plans) {
                    let report = pool
                        .maintain_steps(
                            &id,
                            request.pending,
                            plan,
                            &seeders,
                            request.operation,
                            request.mode,
                        )
                        .await;
                    results.push((id, report));
                }
                Ok(results)
            })
        }));
        self
    }

    /// Register dedicated PostgreSQL allocations for offline fleet maintenance.
    /// Use one maintenance backend per console and the same central registry
    /// as the provisioner. This does not enable pending or central migrations.
    #[cfg(feature = "postgres")]
    #[cfg(feature = "sqlite")]
    pub fn with_postgres_lifecycle(
        self,
        provisioner: Arc<crate::database::PostgresProvisioner>,
        tenant: impl Into<TenantMigrations>,
        seeders: Vec<Seeder>,
    ) -> Result<Self> {
        self.with_server_lifecycle(provisioner, tenant.into(), seeders)
    }

    /// Register dedicated MySQL or MariaDB allocations. Retains the selected
    /// provisioner's account locks, ownership marker and recovery contract.
    #[cfg(feature = "mysql")]
    #[cfg(feature = "sqlite")]
    pub fn with_mysql_lifecycle(
        self,
        provisioner: Arc<crate::database::MySqlProvisioner>,
        tenant: impl Into<TenantMigrations>,
        seeders: Vec<Seeder>,
    ) -> Result<Self> {
        self.with_server_lifecycle(provisioner, tenant.into(), seeders)
    }

    #[cfg(any(feature = "postgres", feature = "mysql"))]
    #[cfg(feature = "sqlite")]
    fn with_server_lifecycle<P: crate::database::maintenance::ServerLifecycle>(
        mut self,
        provisioner: Arc<P>,
        tenant: TenantMigrations,
        seeders: Vec<Seeder>,
    ) -> Result<Self> {
        if self.migrations.is_some()
            || !Arc::ptr_eq(provisioner.registry(), self.issuer.registry().legacy()?)
        {
            return Err(ScopeError::Conflict.into());
        }
        let steps = Arc::new(tenant);
        let issuer = self.issuer.authority.clone();
        let seeders = Arc::new(seeders);
        self.migrations = Some(Box::new(move |ids, all, request, operator| {
            let issuer = issuer.clone();
            let steps = steps.clone();
            let seeders = seeders.clone();
            let provisioner = provisioner.clone();
            Box::pin(async move {
                if request.pending || (request.operation == Operation::Seed && seeders.is_empty()) {
                    return Err(ScopeError::Conflict.into());
                }
                steps.validate(request.operation, request.pending)?;
                let wanted: HashSet<_> = ids.iter().collect();
                let mut targets: Vec<_> = provisioner
                    .registry()
                    .list()
                    .await?
                    .into_iter()
                    .filter(|row| {
                        row.is_active()
                            && provisioner.has_allocation(row.tenant_id())
                            && (all || wanted.contains(row.tenant_id()))
                    })
                    .map(|row| row.revision().clone())
                    .collect();
                targets.sort_by_cached_key(|revision| revision.tenant_id().canonical_bytes());
                let plans = targets
                    .iter()
                    .map(|revision| steps.for_target(&issuer, revision.tenant_id()))
                    .collect::<Result<Vec<_>>>()?;
                if targets.is_empty()
                    || (!all && (wanted.len() != ids.len() || targets.len() != ids.len()))
                    || targets.iter().any(|revision| {
                        !operator.permit(
                            &request.command,
                            &request.args,
                            Some(revision.tenant_id()),
                        )
                    })
                {
                    return Err(ScopeError::Conflict.into());
                }
                let mut results = Vec::new();
                for (revision, plan) in targets.into_iter().zip(plans) {
                    let report = provisioner
                        .maintain_fleet_target(
                            &revision,
                            plan,
                            &seeders,
                            request.operation,
                            request.mode,
                        )
                        .await;
                    results.push((revision.tenant_id().clone(), report));
                }
                Ok(results)
            })
        }));
        Ok(self)
    }

    #[cfg(feature = "sqlite")]
    pub fn with_pool<P: Provisioner>(mut self, pool: Arc<Pool<P>>) -> Self {
        let refill = pool.clone();
        self.refill = Some(Box::new(move || {
            let pool = refill.clone();
            Box::pin(async move { pool.replenish().await })
        }));
        let link = pool.clone();
        self.link = Some(Box::new(move |id| {
            let pool = link.clone();
            Box::pin(async move { pool.set_link(&id, true).await })
        }));
        self.pending = Some(Box::new(move || {
            let pool = pool.clone();
            Box::pin(async move {
                Ok(pool
                    .pending(None, i64::MAX)
                    .await?
                    .into_iter()
                    .map(|row| row.id)
                    .collect())
            })
        }));
        self
    }
}

/// Compatibility entry point for existing scripts and advanced administration.
#[derive(clap::Parser)]
#[command(name = "tenancy:fleet")]
pub struct FleetCommand {
    command: String,
    #[arg(long)]
    central: bool,
    #[arg(long)]
    all: bool,
    #[arg(long)]
    tenant: Vec<String>,
    #[arg(long)]
    status: Option<String>,
    #[arg(last = true)]
    args: Vec<String>,
}

fn label(id: &TenantId) -> String {
    if !id.as_str().starts_with("key:") && id.as_str().parse::<TenantId>().as_ref() == Ok(id) {
        id.as_str().to_owned()
    } else {
        format!("key:{}", crate::resources::hex(&id.canonical_bytes()))
    }
}

fn parse_target(value: &str) -> Result<TenantId> {
    let Some(encoded) = value.strip_prefix("key:") else {
        return Ok(value.parse().map_err(|_| ScopeError::Conflict)?);
    };
    if encoded.len() > 2048 || encoded.len() % 2 != 0 || !encoded.is_ascii() {
        return Err(ScopeError::Conflict.into());
    }
    let bytes = (0..encoded.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&encoded[index..index + 2], 16))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| ScopeError::Conflict)?;
    let target = TenantId::from_canonical_bytes(&bytes).map_err(|_| ScopeError::Conflict)?;
    if crate::resources::hex(&target.canonical_bytes()) != encoded {
        return Err(ScopeError::Conflict.into());
    }
    Ok(target)
}

impl FleetCommand {
    async fn shell(&self, console: &mut Console, service: &FleetConsole) -> Result<u8> {
        let [target] = self.tenant.as_slice() else {
            return Ok(2);
        };
        if self.central || self.all || self.status.is_some() || !self.args.is_empty() {
            return Ok(2);
        }
        let id = parse_target(target)?;
        let issuer = &service.issuer;
        let operator = &service.operator;
        let candidate = run_central(issuer.grant_central()?, async {
            if !operator.permit("shell", &[], Some(&id)) {
                return Err(ScopeError::Conflict.into());
            }
            issuer.observe(&id).await
        })
        .await??;
        let target = label(&id);
        let prompt = format!("{target}>");
        loop {
            let line = match console.ask(prompt.clone()).await {
                Ok(line) => line,
                Err(PromptError::Cancelled) => return Ok(130),
                Err(error) => {
                    console.error(error.to_string());
                    return Ok(1);
                }
            };
            let mut words = line.split_ascii_whitespace();
            let Some(command) = words.next() else {
                continue;
            };
            let args = words.map(str::to_owned).collect::<Vec<_>>();
            if command == "exit" && args.is_empty() {
                return Ok(0);
            }
            if matches!(command, "exit" | "shell")
                || command.starts_with("tenancy:")
                || !command.starts_with(|ch: char| ch.is_ascii_alphanumeric())
                || args.iter().any(|arg| {
                    let name = arg.split_once('=').map_or(arg.as_str(), |(name, _)| name);
                    matches!(name, "--central" | "--tenant" | "--all")
                })
            {
                console.error("Shell command denied.");
                continue;
            }

            let result = run_central(issuer.grant_central()?, async {
                if !operator.permit("shell", &[], Some(&id)) {
                    return Err(ScopeError::Conflict.into());
                }
                if !operator.permit(command, &args, Some(&id)) {
                    return Ok(None);
                }
                // Reissue against the opening observation, so policy can deny
                // new commands without refreshing either tenant generation.
                let grant = issuer.authorize(DurableCandidate {
                    registry: candidate.registry.clone(),
                    owner: candidate.owner.clone(),
                    revision: candidate.revision.clone(),
                })?;
                run_durable_tenant(grant, async {
                    operator.invoke(command.to_owned(), args).await
                })
                .await
                .map(Some)
            })
            .await??;
            match result {
                Some(result) => result.report(console, &target),
                None => console.error("Shell command denied."),
            }
        }
    }

    async fn dispatch(&self, console: &mut Console, service: &FleetConsole) -> Result<u8> {
        let ids = self
            .tenant
            .iter()
            .map(|id| parse_target(id))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if [self.central, self.all, !ids.is_empty()]
            .into_iter()
            .filter(|x| *x)
            .count()
            != 1
        {
            return Ok(2);
        }
        let op = &service.operator;
        if self.command == "purge-expired" {
            #[cfg(not(feature = "sqlite"))]
            return Ok(2);
            #[cfg(feature = "sqlite")]
            {
                if !self.central
                    || self.status.is_some()
                    || (self.args != ["--confirm"] && self.args != ["--preview"])
                {
                    return Ok(2);
                }
                if !op.permit(&self.command, &self.args, None) {
                    return Ok(1);
                }
                let count = service.purge.as_ref().ok_or(ScopeError::Conflict)?(
                    service.issuer.registry().legacy()?.clone(),
                    self.args == ["--preview"],
                )
                .await?;
                console.line(format!("expired {count}"));
                return Ok(0);
            }
        }
        if self.command == "rls" {
            #[cfg(not(feature = "postgres"))]
            return Ok(2);
            #[cfg(feature = "postgres")]
            {
                if !self.central
                    || self.status.is_some()
                    || (self.args != ["--preview"] && self.args != ["--confirm"])
                {
                    return Ok(2);
                }
                if !op.permit(&self.command, &self.args, None) {
                    return Ok(1);
                }
                let (admin, statements) = service.rls.as_ref().ok_or(ScopeError::Conflict)?;
                if statements.is_empty() {
                    return Ok(2);
                }
                console.line(format!("central {} policy statements", statements.len()));
                if self.args == ["--confirm"] {
                    admin
                        .transaction(async |tx| {
                            for sql in statements {
                                tx.query(laravel::db::AssertSqlSafe(sql.clone()))
                                    .statement()
                                    .await?;
                            }
                            service.issuer.registry().verifier()?.require_central()?;
                            Ok(())
                        })
                        .await?;
                }
                return Ok(0);
            }
        }
        if matches!(
            self.command.as_str(),
            "migrate" | "rollback" | "fresh" | "seed"
        ) {
            if service.lifecycle_conflict {
                return Err(ScopeError::Conflict.into());
            }
            let operation = match self.command.as_str() {
                "migrate" => Operation::Migrate,
                "rollback" => Operation::RollbackLast,
                "fresh" => Operation::Fresh,
                "seed" => Operation::Seed,
                _ => unreachable!(),
            };
            let pending = self.args.iter().any(|a| a == "--include-pending");
            let preview = self.args.iter().any(|a| a == "--preview");
            let confirm = self.args.iter().any(|a| a == "--confirm");
            let destructive = matches!(operation, Operation::RollbackLast | Operation::Fresh);
            if self.status.is_some()
                || self.args.len()
                    != usize::from(preview) + usize::from(pending) + usize::from(confirm)
                || (pending && operation != Operation::Migrate)
                || (confirm && !destructive)
                || (destructive && preview == confirm)
            {
                return Ok(2);
            }
            if self.central {
                #[cfg(not(feature = "sqlite"))]
                return Ok(2);
                #[cfg(feature = "sqlite")]
                {
                    if operation != Operation::Migrate
                        || pending
                        || !op.permit("migrate", &self.args, None)
                    {
                        return Ok(1);
                    }
                    let steps = service.central_steps.as_ref().ok_or(ScopeError::Conflict)?;
                    let mode = if preview { Mode::Preview } else { Mode::Apply };
                    let report = service
                        .issuer
                        .registry()
                        .legacy()?
                        .maintain_central(steps, &[], Operation::Migrate, mode)
                        .await?;
                    console.line(format!("central {} changes", report.changes.len()));
                    return Ok(0);
                }
            }
            let maintenance = service.migrations.as_ref().ok_or(ScopeError::Conflict)?;
            // Preserve the established tenant migrate policy argument order.
            let mut args = self.args.clone();
            if operation == Operation::Migrate {
                args.sort_unstable();
            }
            let request = MaintenanceRequest {
                operation,
                mode: if preview {
                    Mode::Preview
                } else if confirm {
                    Mode::ConfirmDestructive
                } else {
                    Mode::Apply
                },
                #[cfg(feature = "sqlite")]
                command: self.command.clone(),
                args,
                pending,
            };
            let mut failed = false;
            for (id, report) in maintenance(ids, self.all, request, op.clone()).await? {
                match report {
                    Ok(report) => {
                        if operation == Operation::Migrate {
                            console.line(format!(
                                "{} {} changes",
                                label(&id),
                                report.changes.len()
                            ));
                        } else {
                            console.line(format!(
                                "{} {} {} {} changes",
                                label(&id),
                                self.command,
                                if report.applied { "applied" } else { "preview" },
                                report.changes.len()
                            ));
                        }
                    }
                    Err(_) => {
                        let name = if operation == Operation::Migrate {
                            "migration"
                        } else {
                            self.command.as_str()
                        };
                        console.line(format!("{} {name} failed", label(&id)));
                        failed = true;
                    }
                }
            }
            return Ok(u8::from(failed));
        }
        if self.command == "refill" {
            if !self.central || self.status.is_some() || !self.args.is_empty() {
                return Ok(2);
            }
            if !op.permit("refill", &[], None) {
                return Ok(1);
            }
            let count = service.refill.as_ref().ok_or(ScopeError::Conflict)?().await?;
            console.line(format!("prepared {count}"));
            return Ok(0);
        }
        if matches!(self.command.as_str(), "down" | "up" | "link") {
            let [id] = ids.as_slice() else { return Ok(2) };
            if self.status.is_some() || !self.args.is_empty() {
                return Ok(2);
            }
            if !op.permit(&self.command, &[], Some(id)) {
                return Ok(1);
            }
            let registry = service.issuer.registry();
            let record = registry
                .get(id)
                .await?
                .filter(|r| r.is_active())
                .ok_or(ScopeError::Conflict)?;
            if self.command == "link" {
                service.link.as_ref().ok_or(ScopeError::Conflict)?(id.clone()).await?;
            } else {
                registry
                    .set_maintenance(record.revision(), self.command == "down")
                    .await?;
            }
            console.line(format!("{} {}", label(id), self.command));
            return Ok(0);
        }
        if self.command == "list" {
            if self.central || !self.args.is_empty() {
                return Ok(2);
            }
            let status = self.status.as_deref().unwrap_or("active");
            if !matches!(status, "active" | "retired" | "pending") {
                return Ok(2);
            }
            let options = [status.to_owned()];
            if !op.permit("list", &options, None) {
                return Ok(1);
            }
            let mut targets = if status == "pending" {
                service.pending.as_ref().ok_or(ScopeError::Conflict)?().await?
            } else {
                service
                    .issuer
                    .registry()
                    .list()
                    .await?
                    .into_iter()
                    .filter(|row| row.is_active() == (status == "active"))
                    .map(|row| row.tenant_id().clone())
                    .collect()
            };
            if !self.all {
                let wanted: HashSet<_> = ids.iter().collect();
                targets.retain(|id| wanted.contains(id));
                if wanted.len() != ids.len() || targets.len() != ids.len() {
                    return Ok(2);
                }
            }
            targets.sort_by_cached_key(TenantId::canonical_bytes);
            if targets
                .iter()
                .any(|id| !op.permit("list", &options, Some(id)))
            {
                return Ok(1);
            }
            for id in targets {
                console.line(format!("{} {status}", label(&id)))
            }
            return Ok(0);
        }
        if self.status.is_some() {
            return Ok(2);
        }
        let invoke = || op.invoke(self.command.clone(), self.args.clone());
        if self.central {
            if !op.permit(&self.command, &self.args, None) {
                return Ok(1);
            }
            let result = invoke().await?;
            result.report(console, "central");
            return Ok(result.code);
        }
        let selection = if self.all {
            Selection::AllActive
        } else {
            Selection::Only(ids)
        };
        let results = service
            .issuer
            .execute_selected(
                selection,
                FailurePolicy::Continue,
                &AtomicBool::new(false),
                |row| op.permit(&self.command, &self.args, Some(row.tenant_id())),
                |_| invoke(),
            )
            .await?;
        let mut failed = results.is_empty();
        for (id, outcome) in results {
            match outcome {
                Outcome::Completed(result) => {
                    result.report(console, &label(&id));
                    failed |= result.code != 0;
                }
                _ => {
                    console.line(format!("{} 1", label(&id)));
                    failed = true;
                }
            }
        }
        Ok(u8::from(failed))
    }
}

#[laravel::console::command]
impl FleetCommand {
    async fn handle(self, console: &mut Console) -> u8 {
        self.run_configured(console).await
    }
}

impl FleetCommand {
    async fn run_configured(self, console: &mut Console) -> u8 {
        let service = match laravel::resolve::<FleetConsole>().await {
            Ok(service) => service,
            Err(error) => {
                if let Some(reason) = error.downcast_ref::<crate::provider::central::InstallError>()
                {
                    console.error(reason.to_string());
                } else {
                    console.error("Tenant operations unavailable. Register .fleet(name, factory) or .installed_migrations in TenantServiceProvider, select Facility::Fleet with the same name in src/config/tenancy.rs and check the authorized operator, registry and migration backend. See docs/tenancy/application.md.");
                }
                return 1;
            }
        };
        self.execute(console, &service).await
    }

    async fn execute(self, console: &mut Console, service: &FleetConsole) -> u8 {
        if self.command == "shell" {
            return self.shell(console, service).await.unwrap_or_else(|_| {
                console.error("Tenant shell closed.");
                1
            });
        }
        let Ok(grant) = service.issuer.authority.grant_central() else {
            return 1;
        };
        run_central(grant, self.dispatch(console, service))
            .await
            .map_err(laravel::Error::from)
            .and_then(|result| result)
            .unwrap_or_else(|error| {
                if let Some(reason) = error.downcast_ref::<crate::provider::central::InstallError>()
                {
                    console.error(reason.to_string());
                    return 1;
                }
                console.error(
                    "Tenant operation failed. Check selection, permissions and supported options.",
                );
                1
            })
    }
}
