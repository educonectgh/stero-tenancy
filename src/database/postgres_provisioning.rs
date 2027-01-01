#[cfg(feature = "sqlite")]
use super::maintenance::{
    Migration, Mode, Operation, Seeder, ServerSelection, maintain_server_selection,
};
use super::maintenance::{Plan, Report};
#[cfg(feature = "sqlite")]
use super::server::validate_grant_tables;
use super::{
    postgres::identifier,
    server::{valid_host, verified_transport},
    *,
};
use crate::persistent_registry::native::NativeRegistry;
#[cfg(feature = "sqlite")]
use crate::persistent_registry::{DatabaseOperation, Recorded};
#[cfg(feature = "sqlite")]
use laravel::str::Uuid;
use laravel::{config::database::PostgresOptions, db::AssertSqlSafe};
use std::fmt;

/// Offline structural administration with an independent PostgreSQL principal.
/// The operator controls the server, grants outside these databases, login
/// creation, and any reconciliation after interrupted native operations.
/// Use [NativePostgresProvisioner] with the native registry.
pub struct PostgresProvisioner<
    #[cfg(feature = "sqlite")] R = SqliteRegistry,
    #[cfg(not(feature = "sqlite"))] R,
> {
    registry: Arc<R>,
    verifier: AuthorityVerifier,
    admin: PostgresOptions,
    targets: HashMap<TenantId, Target>,
    template: String,
}

/// PostgreSQL provisioner backed by the native registry with or without SQLite.
pub type NativePostgresProvisioner = PostgresProvisioner<NativeRegistry>;

struct Target {
    name: String,
    role: String,
    marker: String,
}

/// Redacted results. Unconfirmed server changes require inspection before retry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProvisioningError {
    InvalidConfiguration,
    InvalidRole,
    MissingCreateDatabase,
    CreateUnconfirmed,
    SetupUnconfirmed,
    OwnershipUnverified,
    DeleteUnconfirmed,
}

impl std::error::Error for ProvisioningError {}

impl fmt::Display for ProvisioningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidConfiguration => "invalid PostgreSQL provisioning configuration",
            Self::InvalidRole => "could not verify a restricted PostgreSQL login",
            Self::MissingCreateDatabase => "PostgreSQL database provisioning requires CREATEDB on the actual provisioning login",
            Self::CreateUnconfirmed => "PostgreSQL database creation is unconfirmed",
            Self::SetupUnconfirmed => "PostgreSQL database setup is unconfirmed",
            Self::OwnershipUnverified => "could not verify PostgreSQL database ownership",
            Self::DeleteUnconfirmed => "PostgreSQL database deletion is unconfirmed",
        })
    }
}

#[cfg(feature = "sqlite")]
impl super::maintenance::ServerLifecycle for PostgresProvisioner {
    fn registry(&self) -> &Arc<SqliteRegistry> {
        &self.registry
    }

    fn has_allocation(&self, id: &TenantId) -> bool {
        self.targets.contains_key(id)
    }

    async fn maintain_fleet_target(
        &self,
        expected: &RegistryRevision,
        migrations: super::maintenance::Steps<'_>,
        seeders: &[Seeder],
        operation: Operation,
        mode: Mode,
    ) -> laravel::Result<Report> {
        super::maintenance::maintain_server_fleet_target(
            &self.registry,
            expected,
            migrations,
            seeders,
            operation,
            mode,
            async |plan| self.maintain_observed(expected, plan).await,
        )
        .await
    }
}

#[cfg(feature = "sqlite")]
impl PostgresProvisioner {
    /// Prepare an allowlist of exact names using a dedicated namespace prefix.
    /// The admin connects to an independently managed control database.
    pub fn new(
        registry: Arc<SqliteRegistry>,
        admin: PostgresOptions,
        prefix: &str,
        suffix: &str,
        allocations: impl IntoIterator<Item = ServerAllocation>,
    ) -> laravel::Result<Self> {
        let verifier = registry.verifier().clone();
        let store = registry.store_id().to_owned();
        Self::configure(
            registry,
            verifier,
            &store,
            admin,
            prefix,
            suffix,
            allocations,
        )
    }
}

impl PostgresProvisioner<NativeRegistry> {
    /// Bind one immutable allocation to the admission store and its verifier.
    pub fn native(
        admission: &NativeAdmission,
        admin: PostgresOptions,
        prefix: &str,
        suffix: &str,
        allocation: ServerAllocation,
    ) -> laravel::Result<Self> {
        let store = admission.registry();
        let owner = server::native_owner(store, &allocation.tenant);
        Self::configure(
            store.clone(),
            store.admission_verifier()?.clone(),
            &owner,
            admin,
            prefix,
            suffix,
            [allocation],
        )
    }

    pub(super) fn binding(&self, store: &Arc<NativeRegistry>) -> laravel::Result<String> {
        if !Arc::ptr_eq(store, &self.registry) {
            return Err(ScopeError::Conflict.into());
        }
        let (id, target) = self.targets.iter().next().ok_or(ScopeError::Conflict)?;
        Ok(format!(
            "PostgresProvisioner|{:?}|{:?}|{}|{}|{}|{}|{}|{}",
            self.template,
            id.canonical_bytes(),
            self.admin.host,
            self.admin.port,
            self.admin.username,
            target.name,
            target.role,
            target.marker
        ))
    }

    pub(super) async fn structural(
        &self,
        id: &TenantId,
        action: server::Structural,
    ) -> laravel::Result<()> {
        self.verifier.require_central()?;
        let target = self.targets.get(id).ok_or(ScopeError::Conflict)?;
        let manager = DatabaseManager::new(&Database::default(), ".");
        let control = manager.connect(ConnectionConfig::postgres(self.admin.clone()))?;
        let result = async {
            match action {
                server::Structural::Create => self.create_database(&control, target).await,
                server::Structural::Delete => self.delete_database(&control, target).await,
                server::Structural::Verify => Self::verify_marker(&control, target).await,
            }
        }
        .await;
        control.close().await;
        result
    }
}

impl<R> PostgresProvisioner<R> {
    #[allow(clippy::too_many_arguments)]
    fn configure(
        registry: Arc<R>,
        verifier: AuthorityVerifier,
        store: &str,
        admin: PostgresOptions,
        prefix: &str,
        suffix: &str,
        allocations: impl IntoIterator<Item = ServerAllocation>,
    ) -> laravel::Result<Self> {
        verifier.require_central()?;
        let control = admin.database.as_deref().unwrap_or_default();
        if !identifier(prefix)
            || !prefix.ends_with('_')
            || prefix.starts_with("pg_")
            || !prefix.as_bytes()[0].is_ascii_lowercase()
            || (!suffix.is_empty() && !identifier(suffix))
            || !identifier(control)
            || !identifier(&admin.username)
            || !valid_host(&admin.host)
            || admin.port == 0
            || admin.socket.is_some()
            || admin.options.is_some()
            || !verified_transport(&admin.host, admin.ssl_mode)
            || admin
                .password
                .as_ref()
                .is_none_or(|password| password.is_empty() || password.contains('\0'))
        {
            return Err(ProvisioningError::InvalidConfiguration.into());
        }

        let mut targets = HashMap::new();
        let mut names = HashSet::new();
        let mut roles = HashSet::new();
        let mut allocation_ids = HashSet::new();
        for allocation in allocations {
            let name = format!("{prefix}{}{suffix}", allocation.database_component);
            if !identifier(&allocation.database_component)
                || !identifier(&name)
                || name == control
                || !identifier(&allocation.runtime_role)
                || allocation.runtime_role.starts_with("pg_")
                || allocation.runtime_role == admin.username
                || allocation.allocation_id.is_nil()
                || !names.insert(name.clone())
                || !roles.insert(allocation.runtime_role.clone())
                || !allocation_ids.insert(allocation.allocation_id)
                || targets.contains_key(&allocation.tenant)
            {
                return Err(ProvisioningError::InvalidConfiguration.into());
            }
            targets.insert(
                allocation.tenant,
                Target {
                    name,
                    role: allocation.runtime_role,
                    marker: format!("tenancy-lab:v1:{}:{}", store, allocation.allocation_id),
                },
            );
        }
        if targets.is_empty() {
            return Err(ProvisioningError::InvalidConfiguration.into());
        }
        Ok(Self {
            verifier,
            registry,
            admin,
            targets,
            template: "template0".to_owned(),
        })
    }

    /// Use a dedicated, administrator-audited PostgreSQL template marked as a
    /// template with connections disabled. Never select an application database.
    pub fn with_template(mut self, template: &str) -> laravel::Result<Self> {
        self.verifier.require_central()?;
        if !identifier(template)
            || ["template1", "postgres"].contains(&template)
            || self.admin.database.as_deref() == Some(template)
            || self.targets.values().any(|target| target.name == template)
        {
            return Err(ProvisioningError::InvalidConfiguration.into());
        }
        self.template = template.to_owned();
        Ok(self)
    }
}

#[cfg(feature = "sqlite")]
impl PostgresProvisioner {
    /// Provision an active, drained allocation while durable workers are
    /// stopped. No connection is permitted during initial creation. If setup
    /// fails, an unmarked disabled database is left for operator review.
    pub async fn create(&self, expected: &RegistryRevision) -> laravel::Result<()> {
        let verifier = self.registry.verifier();
        let attempt = verifier.attempt(
            crate::audit::Action::DatabaseProvision,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(self.run(expected, true).await)
    }

    /// Delete only this exact marked database after retirement, lease drain
    /// and worker shutdown. This never forces sessions closed or drops logins.
    pub async fn delete_retired(&self, expected: &RegistryRevision) -> laravel::Result<()> {
        let verifier = self.registry.verifier();
        let attempt = verifier.attempt(
            crate::audit::Action::DatabaseDelete,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(self.run(expected, false).await)
    }

    /// Run or preview native transactional maintenance on one verified,
    /// active database with workers stopped. Callbacks must use only the
    /// supplied transaction and are trusted server administration.
    pub async fn maintain(
        &self,
        expected: &RegistryRevision,
        migrations: &[Migration],
        seeders: &[Seeder],
        operation: Operation,
        mode: Mode,
    ) -> laravel::Result<Report> {
        let attempt = self.registry.verifier().attempt(
            crate::audit::Action::DatabaseMaintenance,
            Some(expected.tenant_id()),
            None,
        );
        let result = async {
            self.registry.verifier().require_central()?;
            let plan = Plan::new(migrations, seeders, operation, mode)?;
            let _exclusive = self.registry.lock_stopped_workers()?;
            let report = self.maintain_locked(expected, &plan, None).await?;
            drop(_exclusive);
            events::DatabaseChange::registered(expected, None, operation.into())
                .confirmed(&report)
                .await;
            Ok(report)
        }
        .await;
        attempt.finish(result)
    }

    super::maintenance::server_schema::schema_api!(true);

    /// Apply maintenance using a durable, replay-safe operation receipt.
    pub async fn maintain_recorded(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
        migrations: &[Migration],
        seeders: &[Seeder],
        operation: Operation,
        mode: Mode,
    ) -> laravel::Result<Recorded<Report>> {
        let plan = Plan::new(migrations, seeders, operation, mode)?;
        plan.require_apply()?;
        self.registry
            .record_database_operation(
                expected,
                id,
                operation.into(),
                self.maintain_locked(expected, &plan, Some(id)),
            )
            .await
    }

    /// Provision an allocation once per durable operation ID.
    pub async fn create_recorded(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
    ) -> laravel::Result<Recorded<()>> {
        self.registry
            .record_database_operation(
                expected,
                id,
                DatabaseOperation::Create,
                self.run_locked(expected, true, Some(id)),
            )
            .await
    }

    /// Delete a retired allocation once per durable operation ID.
    pub async fn delete_retired_recorded(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
    ) -> laravel::Result<Recorded<()>> {
        self.registry
            .record_database_operation(
                expected,
                id,
                DatabaseOperation::Delete,
                self.run_locked(expected, false, Some(id)),
            )
            .await
    }

    async fn maintain_locked(
        &self,
        expected: &RegistryRevision,
        plan: &Plan<'_>,
        operation_id: Option<Uuid>,
    ) -> laravel::Result<Report> {
        self.registry
            .while_drained(expected, true, operation_id, async {
                if operation_id.is_none() && plan.mode != Mode::Preview {
                    events::DatabaseChange::registered(expected, None, plan.operation.into())
                        .before()
                        .await?;
                }
                self.maintain_admitted(expected, plan).await
            })
            .await
    }

    /// Validate and preview all targets before invoking the application
    /// confirmation policy. Only the supplied exact revisions can run.
    pub async fn maintain_parallel(
        &self,
        request: super::maintenance::parallel::ServerRun<'_>,
        confirm: impl FnOnce(&[Report]) -> bool,
    ) -> laravel::Result<Vec<(TenantId, crate::durable::execution::Outcome<Report>)>> {
        request
            .execute(&self.registry, confirm, async |rev, plan| {
                self.maintain_observed(rev, plan).await
            })
            .await
    }

    async fn maintain_admitted(
        &self,
        expected: &RegistryRevision,
        plan: &Plan<'_>,
    ) -> laravel::Result<Report> {
        self.maintain_observed(expected, plan).await?
    }

    async fn maintain_observed(
        &self,
        expected: &RegistryRevision,
        plan: &Plan<'_>,
    ) -> laravel::Result<laravel::Result<Report>> {
        self.maintain_target(expected.tenant_id(), plan).await
    }
}

impl<R> PostgresProvisioner<R> {
    pub(super) async fn maintain_target(
        &self,
        id: &TenantId,
        plan: &Plan<'_>,
    ) -> laravel::Result<laravel::Result<Report>> {
        let target = self.targets.get(id).ok_or(ScopeError::Conflict)?;
        let manager = DatabaseManager::new(&Database::default(), ".");
        let control = manager.connect(ConnectionConfig::postgres(self.admin.clone()))?;
        let connection = manager.connect(ConnectionConfig::postgres(
            self.admin.clone().database(&target.name),
        ))?;
        let result = async {
            Self::verify_marker(&control, target).await?;
            if let Some(result) = plan.native_report(&self.verifier, id, &connection).await {
                return result;
            }
            super::maintenance::observed_verified(&self.verifier, &connection, async |tx| {
                plan.server_report(tx, id).await
            })
            .await
        }
        .await;
        control.close().await;
        connection.close().await;
        result
    }
}

#[cfg(feature = "sqlite")]
impl PostgresProvisioner {
    /// Maintain exactly the selected allocations or explicitly select every
    /// active allocation. Validate the selection before effects, then recheck
    /// each target while it runs. A later error can leave earlier targets
    /// committed; preview the ledgers before resuming.
    pub async fn maintain_selection(
        &self,
        selection: ServerSelection<'_>,
        migrations: &[Migration],
        seeders: &[Seeder],
        operation: Operation,
        mode: Mode,
    ) -> laravel::Result<Vec<Report>> {
        let attempt =
            self.registry
                .verifier()
                .attempt(crate::audit::Action::DatabaseMaintenance, None, None);
        let result = async {
            self.registry.verifier().require_central()?;
            Plan::new(migrations, seeders, operation, mode)?;
            maintain_server_selection(&self.registry, &self.targets, selection, async |revision| {
                self.maintain(revision, migrations, seeders, operation, mode)
                    .await
            })
            .await
        }
        .await;
        attempt.finish(result)
    }

    /// Prepare a restricted NOLOGIN role. The operator installs authentication
    /// material and enables login separately after verifying grants.
    pub async fn prepare_runtime_login(&self, expected: &RegistryRevision) -> laravel::Result<()> {
        let attempt = self.registry.verifier().attempt(
            crate::audit::Action::DatabaseLogin,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(self.with_admin_target(expected, async |control, target| {
            let role = &target.role;
            execute(control, format!("CREATE ROLE \"{role}\" NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS"))
                .await.map_err(|_| ProvisioningError::InvalidRole.into())
        }).await)
    }

    /// Grant ordinary DML on declared public tables of an owned database.
    /// PostgreSQL rolls back the entire grant batch if any table fails.
    pub async fn grant_runtime_tables(
        &self,
        expected: &RegistryRevision,
        tables: &[&str],
    ) -> laravel::Result<()> {
        let attempt = self.registry.verifier().attempt(
            crate::audit::Action::DatabaseGrant,
            Some(expected.tenant_id()),
            None,
        );
        let result = async {
            validate_grant_tables(tables, identifier)?;
            self.with_admin_target(expected, async |control, target| {
                Self::verify_marker(control, target).await?;
                self.verify_role(control, target).await?;
                let manager = DatabaseManager::new(&Database::default(), ".");
                let database = manager.connect(ConnectionConfig::postgres(self.admin.clone().database(&target.name)))?;
                let result = database.transaction(async |tx| {
                    for table in tables {
                        let role = &target.role;
                        tx.query(AssertSqlSafe(format!("GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE public.\"{table}\" TO \"{role}\"")))
                            .statement().await?;
                    }
                    self.registry.verifier().require_central()?;
                    Ok(())
                }).await;
                database.close().await;
                result.map_err(|_| ProvisioningError::SetupUnconfirmed.into())
            }).await
        }.await;
        attempt.finish(result)
    }

    async fn with_admin_target<T>(
        &self,
        expected: &RegistryRevision,
        step: impl AsyncFnOnce(&Connection, &Target) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        let _exclusive = self.registry.lock_stopped_workers()?;
        let target = self
            .targets
            .get(expected.tenant_id())
            .ok_or(ScopeError::Conflict)?;
        let manager = DatabaseManager::new(&Database::default(), ".");
        let control = manager.connect(ConnectionConfig::postgres(self.admin.clone()))?;
        let result = self
            .registry
            .while_drained(expected, true, None, step(&control, target))
            .await;
        control.close().await;
        result
    }

    async fn run(&self, expected: &RegistryRevision, create: bool) -> laravel::Result<()> {
        let _exclusive = self.registry.lock_stopped_workers()?;
        self.run_locked(expected, create, None).await?;
        drop(_exclusive);
        let operation = if create {
            DatabaseOperation::Create
        } else {
            DatabaseOperation::Delete
        };
        events::DatabaseChange::registered(expected, None, operation)
            .confirmed(&())
            .await;
        Ok(())
    }

    async fn run_locked(
        &self,
        expected: &RegistryRevision,
        create: bool,
        operation_id: Option<Uuid>,
    ) -> laravel::Result<()> {
        let target = self
            .targets
            .get(expected.tenant_id())
            .ok_or(ScopeError::Conflict)?;
        let config = ConnectionConfig::postgres(self.admin.clone());
        let manager = DatabaseManager::new(&Database::default(), ".");
        let connection = manager.connect(config)?;
        let result = self
            .registry
            .while_drained(expected, create, operation_id, async {
                if operation_id.is_none() {
                    let operation = if create {
                        DatabaseOperation::Create
                    } else {
                        DatabaseOperation::Delete
                    };
                    events::DatabaseChange::registered(expected, None, operation)
                        .before()
                        .await?;
                }
                if create {
                    self.create_database(&connection, target).await
                } else {
                    self.delete_database(&connection, target).await
                }
            })
            .await;
        connection.close().await;
        result
    }
}

impl<R> PostgresProvisioner<R> {
    async fn verify_role(&self, connection: &Connection, target: &Target) -> laravel::Result<()> {
        let restricted = connection
            .query(
                "SELECT EXISTS (
                SELECT 1 FROM pg_catalog.pg_roles AS role
                WHERE role.rolname = $1
                  AND NOT (role.rolsuper OR role.rolcreatedb OR role.rolcreaterole
                           OR role.rolreplication OR role.rolbypassrls)
                  AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_auth_members WHERE member = role.oid)
            )",
            )
            .bind(target.role.as_str())
            .scalar::<bool>()
            .await
            .map_err(|_| ProvisioningError::InvalidRole)?;
        if restricted != Some(true) {
            return Err(ProvisioningError::InvalidRole.into());
        }
        Ok(())
    }

    async fn create_database(
        &self,
        connection: &Connection,
        target: &Target,
    ) -> laravel::Result<()> {
        // Verify the actual provisioning login, not the application role
        // name or its central schema privileges. Database creation alone
        // needs CREATEDB (or superuser); read/maintenance paths do not.
        if connection.query("SELECT rolsuper OR rolcreatedb FROM pg_catalog.pg_roles WHERE rolname=current_user")
            .scalar::<bool>().await.map_err(|_| ProvisioningError::MissingCreateDatabase)? != Some(true) {
            return Err(ProvisioningError::MissingCreateDatabase.into());
        }
        self.verify_role(connection, target).await?;
        let template = &self.template;
        let allowed = connection.query("SELECT EXISTS (
            SELECT 1 FROM pg_catalog.pg_database WHERE datname = $1 AND datistemplate AND NOT datallowconn
        )").bind(template.as_str()).scalar::<bool>().await
            .map_err(|_| ProvisioningError::InvalidConfiguration)?;
        if allowed != Some(true) {
            return Err(ProvisioningError::InvalidConfiguration.into());
        }
        self.verifier.require_central()?;
        let database = &target.name;
        let role = &target.role;
        execute(
            connection,
            format!(
                "CREATE DATABASE \"{database}\" WITH TEMPLATE \"{template}\" ALLOW_CONNECTIONS false"
            ),
        )
        .await
        .map_err(|_| ProvisioningError::CreateUnconfirmed)?;
        let marker = &target.marker;
        connection
            .transaction(async |tx| {
                for ddl in [
                    format!("REVOKE ALL ON DATABASE \"{database}\" FROM PUBLIC"),
                    format!("GRANT CONNECT ON DATABASE \"{database}\" TO \"{role}\""),
                    format!("COMMENT ON DATABASE \"{database}\" IS '{marker}'"),
                    format!("ALTER DATABASE \"{database}\" ALLOW_CONNECTIONS true"),
                ] {
                    self.verifier.require_central()?;
                    tx.query(AssertSqlSafe(ddl)).statement().await?;
                }
                self.verifier.require_central()?;
                Ok(())
            })
            .await
            .map_err(|_| ProvisioningError::SetupUnconfirmed.into())
    }

    async fn delete_database(
        &self,
        connection: &Connection,
        target: &Target,
    ) -> laravel::Result<()> {
        Self::verify_marker(connection, target).await?;
        self.verifier.require_central()?;
        execute(connection, format!("DROP DATABASE \"{}\"", target.name))
            .await
            .map_err(|_| ProvisioningError::DeleteUnconfirmed.into())
    }

    async fn verify_marker(connection: &Connection, target: &Target) -> laravel::Result<()> {
        let marker = connection.query(
            "SELECT pg_catalog.shobj_description(oid, 'pg_database') AS marker
             FROM pg_catalog.pg_database WHERE datname = $1 AND pg_catalog.pg_get_userbyid(datdba) = CURRENT_USER",
        ).bind(target.name.as_str()).select_one().await
            .map_err(|_| ProvisioningError::OwnershipUnverified)?;
        let marker = marker.and_then(|row| row.try_get::<Option<String>>("marker").ok().flatten());
        if marker.as_deref() != Some(target.marker.as_str()) {
            return Err(ProvisioningError::OwnershipUnverified.into());
        }
        Ok(())
    }
}

// DDL interpolates only identifiers previously validated for an exact allowlist.
async fn execute(connection: &Connection, ddl: String) -> laravel::Result<()> {
    connection.query(AssertSqlSafe(ddl)).unprepared().await?;
    Ok(())
}
