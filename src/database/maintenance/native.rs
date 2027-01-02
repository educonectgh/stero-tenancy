//! Use Laravel's own ledger and runner on a verified, drained allocation.
//! Only this module depends on the pinned database component directly.
//! The 0.7 facade's db::migrate() also runs host migrations and schema dumps.
use super::*;
use crate::{Authority, TenantSnapshot, run_tenant};
use laravel::{
    Application,
    config::Env,
    db::{Driver, Migrations},
};
use laravel_migrations::db::migrations::{MigrationsInternals as _, Migrator};

/// Pass the result of Laravel's migrations! for database/migrations/tenant
/// to the lifecycle builder. Existing reversible manifests remain usable.
pub enum TenantMigrations {
    Laravel(Migrations),
    Reversible(Vec<Migration>),
}

impl From<Migrations> for TenantMigrations {
    fn from(value: Migrations) -> Self {
        Self::Laravel(value)
    }
}

impl From<Vec<Migration>> for TenantMigrations {
    fn from(value: Vec<Migration>) -> Self {
        Self::Reversible(value)
    }
}

#[derive(Clone)]
pub(crate) struct ScopedFiles<'a> {
    files: &'a Migrations,
    issuer: &'a Authority,
    owner: TenantSnapshot,
}

impl ScopedFiles<'_> {
    pub(super) fn grant(&self) -> Result<crate::TenantGrant, ScopeError> {
        self.issuer.grant_tenant(self.owner.clone())
    }
}

pub(crate) enum Steps<'a> {
    Laravel(ScopedFiles<'a>),
    Reversible(&'a [Migration]),
}

impl TenantMigrations {
    // Capture before operator authorization. A rotation while a previous
    // target is running must invalidate the decision for this tenant.
    pub(crate) fn for_target<'a>(
        &'a self,
        issuer: &'a Authority,
        id: &TenantId,
    ) -> laravel::Result<Steps<'a>> {
        Ok(match self {
            Self::Laravel(files) => Steps::Laravel(ScopedFiles {
                files,
                issuer,
                owner: issuer.verifier().snapshot_tenant(id)?,
            }),
            Self::Reversible(steps) => Steps::Reversible(steps),
        })
    }

    pub(crate) fn validate(&self, operation: Operation, pending: bool) -> laravel::Result<()> {
        if let Self::Laravel(set) = self {
            if pending || !matches!(operation, Operation::Migrate | Operation::Seed) {
                return Err(invalid(
                    "Laravel tenant migrations require active tenants and forward operations",
                ));
            }
            set.validate()
                .map_err(|_| invalid("duplicate tenant migration"))?;
            if set.by_name().keys().any(|name| {
                matches!(
                    *name,
                    "0001_01_01_000004_create_tenants_table"
                        | "0001_01_01_000006_create_domains_table"
                        | "0001_01_01_000007_create_tenancy_tables"
                        | "0001_01_01_000008_create_tenancy_queue_tables"
                        | "0001_01_01_000009_create_tenancy_sync_tables"
                        | "2027_01_02_145542_create_tenants_table"
                        | "2027_01_02_145543_create_domains_table"
                        | "2027_01_02_145544_create_tenancy_tables"
                        | "0001_create_tenants"
                        | "0002_create_domains"
                        | "0003_create_tenancy"
                        | "0003_create_native_leases"
                        | "0004_create_native_fleet"
                        | "0005_create_native_receipts"
                        | "0006_create_native_runtime"
                )
            }) {
                return Err(invalid("central registry migrations cannot run on tenants"));
            }
        }
        Ok(())
    }
}

impl<'a> Plan<'a> {
    pub(crate) fn fleet(
        steps: Steps<'a>,
        seeders: &'a [Seeder],
        operation: Operation,
        mode: Mode,
    ) -> laravel::Result<Self> {
        match steps {
            Steps::Reversible(steps) => Self::new(steps, seeders, operation, mode),
            Steps::Laravel(set) => {
                if !matches!(operation, Operation::Migrate | Operation::Seed) {
                    return Err(invalid("Laravel tenant files run forward only"));
                }
                let mut plan = Self::new(&[], seeders, operation, mode)?;
                plan.native = Some(set);
                Ok(plan)
            }
        }
    }

    // None delegates to the existing transaction-backed reversible/seed path.
    // An inner error is a known preflight refusal. After dispatch, any error
    // is uncertain: a prior file or a nontransactional statement may have committed.
    pub(in crate::database) async fn native_report(
        &self,
        verifier: &crate::AuthorityVerifier,
        tenant: &TenantId,
        connection: &Connection,
    ) -> Option<laravel::Result<laravel::Result<Report>>> {
        let scoped = self.native.as_ref()?;
        if scoped.owner.tenant_id() != tenant || !scoped.owner.issued_by(verifier) {
            return Some(Ok(Err(ScopeError::Conflict.into())));
        }
        let grant = match scoped.grant() {
            Ok(grant) => grant,
            Err(error) => return Some(Ok(Err(error.into()))),
        };
        let runner = Migrator {
            connection: connection.clone(),
            migrations: scoped.files,
        };
        let changes = match pending(&runner, tenant).await {
            Ok(changes) => changes,
            Err(error) => return Some(Ok(Err(error))),
        };
        if self.operation == Operation::Seed {
            if changes.is_empty() {
                return None;
            }
            return Some(Ok(Err(invalid(
                "apply pending tenant migrations before seeding",
            ))));
        }
        let applied = self.mode != Mode::Preview;
        if applied && !changes.is_empty() {
            // Use a separate Laravel context even for default db helpers in a
            // migration. Never inherit the host's central connection or providers.
            let work = apply_native(&scoped.owner, tenant, &runner, &changes);
            if let Err(error) = run_tenant(grant, work)
                .await
                .map_err(laravel::Error::from)
                .flatten()
            {
                return Some(Err(error));
            }
        }
        Some(Ok(Ok(Report {
            tenant: tenant.clone(),
            applied,
            changes,
        })))
    }
}

// Recheck the live allocation on the isolated connection before any DDL.
// MySQL and MariaDB must already be fenced by the provisioner.
async fn allocation(db: &Connection) -> laravel::Result<String> {
    let sql = match db.driver() {
        Driver::Sqlite => "SELECT owner FROM tenancy_allocation WHERE singleton=1 AND customized=1",
        Driver::Postgres => {
            "SELECT pg_catalog.shobj_description(oid, 'pg_database')
             FROM pg_catalog.pg_database WHERE datname=current_database()
             AND pg_catalog.pg_get_userbyid(datdba)=CURRENT_USER"
        }
        Driver::MySql | Driver::MariaDb => {
            "SELECT marker FROM tenancy_lab_allocation WHERE singleton=1 AND maintenance_pending=1"
        }
    };
    db.query(sql)
        .scalar::<String>()
        .await?
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ScopeError::Conflict.into())
}

async fn apply_native(
    owner: &TenantSnapshot,
    tenant: &TenantId,
    runner: &Migrator<'_>,
    changes: &[Change],
) -> laravel::Result<()> {
    let marker = allocation(&runner.connection).await?;
    let target = runner.connection.configuration().clone();
    let isolated = Application::configure()
        .replace_env(Env::default())
        .with_config(move |config, _| {
            config.database = Database::default();
            config.database.default = "tenant".into();
            config.database.add_connection("tenant", target);
        })
        .create();
    isolated.boot().await?;
    isolated
        .scope(async || {
            let db = laravel::db::default_connection()?;
            let result = async {
                owner.require_current()?;
                let scoped = Migrator {
                    connection: db.clone(),
                    migrations: runner.migrations,
                };
                if db.driver() != runner.connection.driver()
                    || allocation(&db).await? != marker
                    || pending(&scoped, tenant).await? != changes
                {
                    return Err(ScopeError::Conflict.into());
                }
                let count = scoped.migrate(|_| {}).await?;
                owner.require_current()?;
                if count != changes.len()
                    || allocation(&db).await? != marker
                    || !pending(&scoped, tenant).await?.is_empty()
                {
                    return Err(ScopeError::Conflict.into());
                }
                Ok::<_, laravel::Error>(())
            }
            .await;
            db.close().await;
            result
        })
        .await
}

async fn pending(runner: &Migrator<'_>, tenant: &TenantId) -> laravel::Result<Vec<Change>> {
    let db = &runner.connection;
    if db.schema().has_view("migrations").await? || db.schema().has_view(LEDGER).await? {
        return Err(invalid("tenant migration history must be a table"));
    }
    if db.schema().has_table(LEDGER).await? {
        let history = db
            .query("SELECT owner, kind, name, position FROM tenancy_lab_maintenance")
            .select_as::<History>()
            .await?;
        // Seed receipts remain package-owned. Never import reversible history
        // or a compacted checkpoint by matching its name to a Laravel file.
        let owner = tenant.canonical_bytes();
        if history
            .iter()
            .any(|row| row.kind != 1 || row.owner != owner)
        {
            return Err(invalid(
                "existing maintenance history requires explicit reconciliation",
            ));
        }
    }
    let mut files = runner.migrations.by_name();
    for row in runner.ran().await? {
        if row.batch <= 0 || row.batch == i64::MAX || files.remove(row.name.as_str()).is_none() {
            return Err(invalid(
                "unrecognized or duplicate Laravel migration history",
            ));
        }
    }
    Ok(files.into_keys().map(Change::Migrate).collect())
}
