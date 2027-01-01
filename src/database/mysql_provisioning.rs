#[cfg(feature = "sqlite")]
use super::maintenance::{
    Migration, Mode, Operation, Seeder, ServerSelection, maintain_server_selection,
};
use super::maintenance::{Plan, Report};
#[cfg(feature = "sqlite")]
use super::server::validate_grant_tables;
use super::{
    server::{valid_host, verified_transport},
    *,
};
use crate::persistent_registry::native::NativeRegistry;
#[cfg(feature = "sqlite")]
use crate::persistent_registry::{DatabaseOperation, Recorded};
#[cfg(feature = "sqlite")]
use laravel::str::Uuid;
use laravel::{config::database::MySqlOptions, db::AssertSqlSafe};
use std::fmt;

/// Offline administration of dedicated MySQL or MariaDB databases. Prepare
/// separate restricted accounts at '%' before provisioning. Keep accounts
/// exclusively bound to their allocations and grant access to application
/// tables individually. The ownership table is reserved for the admin.
/// Use [NativeMySqlProvisioner] with the native registry.
pub struct MySqlProvisioner<
    #[cfg(feature = "sqlite")] R = SqliteRegistry,
    #[cfg(not(feature = "sqlite"))] R,
> {
    registry: Arc<R>,
    verifier: AuthorityVerifier,
    flavor: MySqlFlavor,
    admin: MySqlOptions,
    targets: HashMap<TenantId, Target>,
}

/// MySQL or MariaDB provisioner backed by the native registry with or without SQLite.
pub type NativeMySqlProvisioner = MySqlProvisioner<NativeRegistry>;

struct Target {
    database: String,
    role: String,
    marker: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MySqlProvisioningError {
    InvalidConfiguration,
    MissingCreateDatabase,
    CreateUnconfirmed,
    SetupUnconfirmed,
    OwnershipUnverified,
    DeleteUnconfirmed,
    MaintenanceUnconfirmed,
}

impl std::error::Error for MySqlProvisioningError {}

impl fmt::Display for MySqlProvisioningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidConfiguration => "invalid MySQL-compatible provisioning configuration",
            Self::MissingCreateDatabase => "database provisioning requires direct CREATE on the target database and INSERT on its ownership table",
            Self::CreateUnconfirmed => "database creation is unconfirmed",
            Self::SetupUnconfirmed => "ownership record setup is unconfirmed",
            Self::OwnershipUnverified => "could not verify database ownership",
            Self::DeleteUnconfirmed => "database deletion is unconfirmed",
            Self::MaintenanceUnconfirmed => "database maintenance requires reconciliation",
        })
    }
}

#[cfg(feature = "sqlite")]
impl super::maintenance::ServerLifecycle for MySqlProvisioner {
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
            // DDL may commit implicitly. Never classify a server failure as
            // a proven rollback or remove the existing pending marker.
            async |plan| self.maintain_admitted(expected, plan).await.map(Ok),
        )
        .await
    }
}

#[cfg(feature = "sqlite")]
impl MySqlProvisioner {
    /// The control principal needs to manage databases, see all sessions and
    /// lock provisioned accounts. Supply TLS outside a loopback lab.
    pub fn new(
        registry: Arc<SqliteRegistry>,
        flavor: MySqlFlavor,
        admin: MySqlOptions,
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
            flavor,
            admin,
            prefix,
            suffix,
            allocations,
        )
    }
}

impl MySqlProvisioner<NativeRegistry> {
    /// Bind one immutable allocation to the admission store and its verifier.
    pub fn native(
        admission: &NativeAdmission,
        flavor: MySqlFlavor,
        admin: MySqlOptions,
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
            flavor,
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
            "MySqlProvisioner|{:?}|{:?}|{}|{}|{}|{}|{}|{}",
            self.flavor,
            id.canonical_bytes(),
            self.admin.host,
            self.admin.port,
            self.admin.username,
            target.database,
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
        let control = manager.connect(self.flavor.connection(self.admin.clone()))?;
        let result = async {
            self.verify_flavor(&control).await?;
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

impl<R> MySqlProvisioner<R> {
    #[allow(clippy::too_many_arguments)]
    fn configure(
        registry: Arc<R>,
        verifier: AuthorityVerifier,
        store: &str,
        flavor: MySqlFlavor,
        admin: MySqlOptions,
        prefix: &str,
        suffix: &str,
        allocations: impl IntoIterator<Item = ServerAllocation>,
    ) -> laravel::Result<Self> {
        verifier.require_central()?;
        if !identifier(prefix, 64)
            || !prefix.as_bytes()[0].is_ascii_lowercase()
            || (!suffix.is_empty() && !identifier(suffix, 64))
            || !valid_host(&admin.host)
            || admin.port == 0
            || admin.socket.is_some()
            || !verified_transport(&admin.host, admin.ssl_mode)
            || admin.enable_cleartext_plugin
            || admin.charset != "utf8mb4"
            || admin
                .password
                .as_ref()
                .is_none_or(|password| password.is_empty() || password.contains('\0'))
        {
            return Err(MySqlProvisioningError::InvalidConfiguration.into());
        }

        let mut targets = HashMap::new();
        let mut databases = HashSet::new();
        let mut roles = HashSet::new();
        let mut allocation_ids = HashSet::new();
        for allocation in allocations {
            let database = format!("{prefix}{}{suffix}", allocation.database_component);
            if !identifier(&allocation.database_component, 64)
                || !identifier(&database, 64)
                || matches!(
                    database.as_str(),
                    "mysql" | "information_schema" | "performance_schema" | "sys"
                )
                || admin.database.as_deref() == Some(database.as_str())
                || !identifier(&allocation.runtime_role, 32)
                || matches!(allocation.runtime_role.as_str(), "root" | "mysql")
                || allocation.runtime_role == admin.username
                || allocation.allocation_id.is_nil()
                || !databases.insert(database.clone())
                || !roles.insert(allocation.runtime_role.clone())
                || !allocation_ids.insert(allocation.allocation_id)
                || targets.contains_key(&allocation.tenant)
            {
                return Err(MySqlProvisioningError::InvalidConfiguration.into());
            }
            targets.insert(
                allocation.tenant,
                Target {
                    database,
                    role: allocation.runtime_role,
                    marker: format!("tenancy-lab:v1:{}:{}", store, allocation.allocation_id),
                },
            );
        }
        if targets.is_empty() {
            return Err(MySqlProvisioningError::InvalidConfiguration.into());
        }
        Ok(Self {
            verifier,
            registry,
            flavor,
            admin,
            targets,
        })
    }
}

#[cfg(feature = "sqlite")]
impl MySqlProvisioner {
    /// Create the database and install an admin-only ownership marker. On a
    /// partial create, inspect the physical state before reconciling. Existing
    /// databases are never adopted, altered or removed by this method.
    pub async fn create(&self, expected: &RegistryRevision) -> laravel::Result<()> {
        let attempt = self.registry.verifier().attempt(
            crate::audit::Action::DatabaseProvision,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(self.run(expected, true).await)
    }

    /// Drop the exact marked database only after registry retirement and
    /// drain, then leave the dedicated login locked. Stop all other clients
    /// and administrators before maintenance. A live session blocks removal.
    pub async fn delete_retired(&self, expected: &RegistryRevision) -> laravel::Result<()> {
        let attempt = self.registry.verifier().attempt(
            crate::audit::Action::DatabaseDelete,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(self.run(expected, false).await)
    }

    /// Run or preview maintenance on one owned database. Apply locks the
    /// dedicated runtime account; after a successful run, trusted operations
    /// may unlock it separately. MySQL-compatible DDL can commit implicitly.
    /// An interrupted apply persists a pending marker and blocks subsequent
    /// maintenance and deletion until the operator reconciles physical state.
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

    super::maintenance::server_schema::schema_api!(false);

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
                self.maintain_admitted(rev, plan).await.map(Ok)
            })
            .await
    }

    async fn maintain_admitted(
        &self,
        expected: &RegistryRevision,
        plan: &Plan<'_>,
    ) -> laravel::Result<Report> {
        self.maintain_target(expected.tenant_id(), plan).await
    }
}

impl<R> MySqlProvisioner<R> {
    pub(super) async fn maintain_target(
        &self,
        id: &TenantId,
        plan: &Plan<'_>,
    ) -> laravel::Result<Report> {
        let target = self.targets.get(id).ok_or(ScopeError::Conflict)?;
        let manager = DatabaseManager::new(&Database::default(), ".");
        let control = manager.connect(self.flavor.connection(self.admin.clone()))?;
        let connection = manager.connect(
            self.flavor
                .connection(self.admin.clone().database(&target.database)),
        )?;
        let result = async {
            self.verify_flavor(&control).await?;
            Self::verify_marker(&control, target).await?;
            let preview = plan
                .preview()
                .execute_verified(&self.verifier, id, &connection)
                .await?;
            if plan.is_preview() {
                return Ok(preview);
            }
            #[cfg(feature = "sqlite")]
            let compact = matches!(
                plan.schema,
                Some(super::maintenance::server_schema::Task::Compact(..))
            );
            #[cfg(not(feature = "sqlite"))]
            let compact = false;
            if preview.changes.is_empty() && !compact {
                return Ok(Report {
                    applied: true,
                    ..preview
                });
            }
            connection.close().await;
            self.lock_drained_login(&control, target).await?;
            let connection = manager.connect(connection.configuration().clone())?;
            Self::set_pending(&control, target, 1).await?;
            let report = plan.execute_verified(&self.verifier, id, &connection).await;
            connection.close().await;
            let report = report.map_err(|_| MySqlProvisioningError::MaintenanceUnconfirmed)?;
            self.verifier.require_central()?;
            Self::set_pending(&control, target, 0).await?;
            Ok(report)
        }
        .await;
        control.close().await;
        connection.close().await;
        result
    }

    async fn set_pending(
        connection: &Connection,
        target: &Target,
        pending: i64,
    ) -> laravel::Result<()> {
        let database = &target.database;
        let changed = connection
            .query(AssertSqlSafe(format!(
                "UPDATE `{database}`.tenancy_lab_allocation SET maintenance_pending = ?
             WHERE singleton = 1 AND marker = ? AND maintenance_pending = ?"
            )))
            .bind(pending)
            .bind(target.marker.as_str())
            .bind(1 - pending)
            .update()
            .await
            .map_err(|_| MySqlProvisioningError::MaintenanceUnconfirmed)?;
        if changed != 1 {
            return Err(MySqlProvisioningError::MaintenanceUnconfirmed.into());
        }
        Ok(())
    }
}

#[cfg(feature = "sqlite")]
impl MySqlProvisioner {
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

    /// Prepare the dedicated account in a locked state. Authentication
    /// material is installed by the operator through a separate trusted path.
    pub async fn prepare_runtime_login(&self, expected: &RegistryRevision) -> laravel::Result<()> {
        let attempt = self.registry.verifier().attempt(
            crate::audit::Action::DatabaseLogin,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(
            self.with_admin_target(expected, async |control, target| {
                let role = &target.role;
                execute(control, format!("CREATE USER '{role}'@'%' ACCOUNT LOCK"))
                    .await
                    .map_err(|_| MySqlProvisioningError::SetupUnconfirmed.into())
            })
            .await,
        )
    }

    /// Lock the drained login and grant DML only on listed application tables.
    /// Grant DDL can commit separately. After a failure, verify and complete
    /// the intended grants while the account remains locked.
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
            validate_grant_tables(tables, |table| identifier(table, 64))?;
            self.with_admin_target(expected, async |control, target| {
                Self::verify_marker(control, target).await?;
                self.lock_drained_login(control, target).await?;
                let database = &target.database;
                let role = &target.role;
                for table in tables {
                    self.registry.verifier().require_central()?;
                    execute(control, format!("GRANT SELECT, INSERT, UPDATE, DELETE ON `{database}`.`{table}` TO '{role}'@'%'"))
                        .await.map_err(|_| MySqlProvisioningError::SetupUnconfirmed)?;
                }
                Ok(())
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
        let control = manager.connect(self.flavor.connection(self.admin.clone()))?;
        let result = self
            .registry
            .while_drained(expected, true, None, async {
                self.verify_flavor(&control).await?;
                step(&control, target).await
            })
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
        let manager = DatabaseManager::new(&Database::default(), ".");
        let connection = manager.connect(self.flavor.connection(self.admin.clone()))?;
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
                self.verify_flavor(&connection).await?;
                self.registry.verifier().require_central()?;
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

impl<R> MySqlProvisioner<R> {
    async fn verify_flavor(&self, connection: &Connection) -> laravel::Result<()> {
        let actual = connection
            .query("SELECT VERSION()")
            .scalar::<String>()
            .await
            .map_err(|_| MySqlProvisioningError::InvalidConfiguration)?;
        if !actual.is_some_and(|version| {
            version.contains("MariaDB") == (self.flavor == MySqlFlavor::MariaDb)
        }) {
            return Err(MySqlProvisioningError::InvalidConfiguration.into());
        }
        Ok(())
    }

    async fn create_database(
        &self,
        connection: &Connection,
        target: &Target,
    ) -> laravel::Result<()> {
        let database = &target.database;
        connection
            .transaction(async |tx| {
                use crate::provider::central::mysql_direct_privilege;
                if !mysql_direct_privilege(tx, database, None, "CREATE").await?
                    || !mysql_direct_privilege(
                        tx,
                        database,
                        Some("tenancy_lab_allocation"),
                        "INSERT",
                    )
                    .await?
                {
                    return Err(MySqlProvisioningError::MissingCreateDatabase.into());
                }
                Ok(())
            })
            .await
            .map_err(|_| MySqlProvisioningError::MissingCreateDatabase)?;
        self.verifier.require_central()?;
        execute(
            connection,
            format!("CREATE DATABASE `{database}` CHARACTER SET utf8mb4"),
        )
        .await
        .map_err(|_| MySqlProvisioningError::CreateUnconfirmed)?;
        self.verifier.require_central()?;
        let ledger = format!("`{database}`.tenancy_lab_allocation");
        execute(connection, format!(
            "CREATE TABLE {ledger} (singleton INT PRIMARY KEY, marker VARCHAR(128) NOT NULL, maintenance_pending BIGINT NOT NULL DEFAULT 0) ENGINE=InnoDB"
        )).await.map_err(|_| MySqlProvisioningError::SetupUnconfirmed)?;
        self.verifier.require_central()?;
        connection
            .query(AssertSqlSafe(format!(
                "INSERT INTO {ledger} (singleton, marker) VALUES (1, ?)"
            )))
            .bind(target.marker.as_str())
            .statement()
            .await
            .map_err(|_| MySqlProvisioningError::SetupUnconfirmed)?;
        Ok(())
    }

    async fn delete_database(
        &self,
        connection: &Connection,
        target: &Target,
    ) -> laravel::Result<()> {
        Self::verify_marker(connection, target).await?;
        self.lock_drained_login(connection, target).await?;
        self.verifier.require_central()?;
        execute(connection, format!("DROP DATABASE `{}`", target.database))
            .await
            .map_err(|_| MySqlProvisioningError::DeleteUnconfirmed.into())
    }

    async fn verify_marker(connection: &Connection, target: &Target) -> laravel::Result<()> {
        #[derive(laravel::db::FromRow)]
        struct State {
            marker: String,
            maintenance_pending: i64,
        }

        let database = &target.database;
        let state = connection.query(AssertSqlSafe(format!(
            "SELECT marker, maintenance_pending FROM `{database}`.tenancy_lab_allocation WHERE singleton = 1"
        ))).select_one_as::<State>().await.map_err(|_| MySqlProvisioningError::OwnershipUnverified)?
            .filter(|state| state.marker == target.marker)
            .ok_or(MySqlProvisioningError::OwnershipUnverified)?;
        if state.maintenance_pending != 0 {
            return Err(MySqlProvisioningError::MaintenanceUnconfirmed.into());
        }
        Ok(())
    }

    async fn lock_drained_login(
        &self,
        connection: &Connection,
        target: &Target,
    ) -> laravel::Result<()> {
        let can_inspect = connection
            .query(
                "SELECT COUNT(*) FROM information_schema.USER_PRIVILEGES
             WHERE PRIVILEGE_TYPE = 'PROCESS' AND GRANTEE = CONCAT(
                 QUOTE(SUBSTRING_INDEX(CURRENT_USER(), '@', 1)), '@',
                 QUOTE(SUBSTRING_INDEX(CURRENT_USER(), '@', -1)))",
            )
            .scalar::<i64>()
            .await
            .map_err(|_| MySqlProvisioningError::DeleteUnconfirmed)?;
        if can_inspect != Some(1) {
            return Err(MySqlProvisioningError::DeleteUnconfirmed.into());
        }
        self.verifier.require_central()?;
        let role = &target.role;
        let accounts = connection
            .query("SELECT COUNT(*) FROM mysql.user WHERE User = ? HAVING COUNT(*) = 1 AND MIN(Host) = '%'")
            .bind(role.as_str())
            .scalar::<i64>()
            .await
            .map_err(|_| MySqlProvisioningError::DeleteUnconfirmed)?;
        if accounts != Some(1) {
            return Err(MySqlProvisioningError::DeleteUnconfirmed.into());
        }
        execute(connection, format!("ALTER USER '{role}'@'%' ACCOUNT LOCK"))
            .await
            .map_err(|_| MySqlProvisioningError::DeleteUnconfirmed)?;
        let active = connection
            .query("SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER = ? OR DB = ?")
            .bind(role.as_str())
            .bind(target.database.as_str())
            .scalar::<i64>()
            .await
            .map_err(|_| MySqlProvisioningError::DeleteUnconfirmed)?;
        if active != Some(0) {
            return Err(RegistryError::DrainPending.into());
        }
        Ok(())
    }
}

fn identifier(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

async fn execute(connection: &Connection, ddl: String) -> laravel::Result<()> {
    connection.query(AssertSqlSafe(ddl)).unprepared().await?;
    Ok(())
}
