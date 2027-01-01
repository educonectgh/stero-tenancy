use super::*;
use crate::{database::TenantDatabases, persistent_registry::private_connection, resources::hex};
use crate::{
    durable::{NativeAdmission, RegistryHandle},
    persistent_registry::native::NativeRegistry,
};
use std::{
    fs,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// Trusted native migration and seed callbacks. Keep all effects in tx.
pub trait SqliteTemplate: Send + Sync + 'static {
    fn seed(
        &self,
        tx: &mut Transaction<'_>,
        defaults: &TenantMetadata,
    ) -> impl Future<Output = Result<()>> + Send;
    fn personalize(
        &self,
        tx: &mut Transaction<'_>,
        profile: &TenantMetadata,
    ) -> impl Future<Output = Result<()>> + Send;
}

pub struct SqliteFiles<T> {
    registry: RegistryHandle,
    root: PathBuf,
    binding: String,
    template: T,
}

impl<T: SqliteTemplate> SqliteFiles<T> {
    /// A dedicated private directory with stable ancestry and no outside writers.
    pub fn new(
        registry: Arc<SqliteRegistry>,
        root: &Path,
        version: &str,
        template: T,
    ) -> Result<Self> {
        Self::open(RegistryHandle::Legacy(registry), root, version, template)
    }

    pub fn native(
        admission: &NativeAdmission,
        root: &Path,
        version: &str,
        template: T,
    ) -> Result<Self> {
        Self::open(
            RegistryHandle::Native(admission.registry().clone()),
            root,
            version,
            template,
        )
    }

    fn open(registry: RegistryHandle, root: &Path, version: &str, template: T) -> Result<Self> {
        registry.verifier()?.require_central()?;
        label(version)?;
        if root.canonicalize()? != root || !root.is_dir() {
            return Err(invalid());
        }
        let m = root.metadata()?;
        let binding = format!(
            "sqlite:{}:{}:{}:{version}",
            Self::store(&registry),
            m.dev(),
            m.ino()
        );
        Ok(Self {
            registry,
            root: root.into(),
            binding,
            template,
        })
    }

    fn store(registry: &RegistryHandle) -> &str {
        match registry {
            RegistryHandle::Legacy(store) => store.store_id(),
            RegistryHandle::Native(store) => store.store_id(),
        }
    }

    fn file(&self, id: &TenantId) -> Result<PathBuf> {
        self.registry.verifier()?.require_central()?;
        let m = self.root.metadata()?;
        let prefix = format!(
            "sqlite:{}:{}:{}:",
            Self::store(&self.registry),
            m.dev(),
            m.ino()
        );
        if !self.binding.starts_with(&prefix) || self.root.canonicalize()? != self.root {
            return Err(invalid());
        }
        let path = self.root.join(format!(
            "{}.sqlite",
            hex(&Sha256::digest(id.canonical_bytes()))
        ));
        if path.try_exists()? {
            let meta = path.symlink_metadata()?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(invalid());
            }
        }
        for suffix in ["-wal", "-shm", "-journal"] {
            match fs::symlink_metadata(path.with_file_name(format!(
                "{}{suffix}",
                path.file_name().ok_or_else(invalid)?.to_string_lossy()
            ))) {
                Ok(_) => return Err(invalid()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(path)
    }

    async fn apply(
        &self,
        id: &TenantId,
        seed: Option<&TenantMetadata>,
        profile: Option<&TenantMetadata>,
    ) -> Result<()> {
        self.apply_checked(id, seed, profile, false).await
    }

    async fn verify_published(&self, id: &TenantId) -> Result<()> {
        self.apply_checked(id, None, None, true).await
    }

    async fn apply_checked(
        &self,
        id: &TenantId,
        seed: Option<&TenantMetadata>,
        profile: Option<&TenantMetadata>,
        require_published: bool,
    ) -> Result<()> {
        let path = self.file(id)?;
        let native = matches!(self.registry, RegistryHandle::Native(_));
        // V5 claims each effect once. Only the legacy pool resumes a seed.
        let created = seed.is_some() && (native || !path.try_exists()?);
        if created {
            rustix::fs::accessat(
                rustix::fs::CWD,
                &self.root,
                rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK,
                rustix::fs::AtFlags::EACCESS,
            )
            .map_err(|_| std::io::Error::other("SQLite provisioning requires write/search access to the configured tenant directory"))?;
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)?;
        }
        let connection = private_connection(&path)?;
        let owner = format!("{}:{}", self.binding, hex(&id.canonical_bytes()));
        let result = async {
            if created {
                // Commit ownership independently so a rolled-back seed can be pruned.
                connection.transaction(async |tx| {
                    if tx.query("SELECT COUNT(*) FROM sqlite_schema").scalar::<i64>().await? != Some(0) {
                        return Err(invalid());
                    }
                    tx.query("CREATE TABLE tenancy_allocation (singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                        owner TEXT NOT NULL, customized INTEGER NOT NULL)")
                        .statement().await?;
                    tx.query("INSERT INTO tenancy_allocation VALUES(1,?,-1)")
                        .bind(&owner).statement().await?;
                    Ok(())
                }).await?;
            }
            connection.transaction(async |tx| {
                if !tx.schema().has_table("tenancy_allocation").await? {
                    return Err(invalid());
                }
                // -1: owned and unseeded, 0: seeded, 1: personalized.
                let customized = tx.query("SELECT customized FROM tenancy_allocation WHERE singleton=1 AND owner=?")
                    .bind(&owner).scalar::<i64>().await?.ok_or_else(invalid)?;
                if require_published && customized != 1 {
                    return Err(invalid());
                }
                match (customized, seed, profile) {
                    (-1, Some(defaults), None) => {
                        self.template.seed(tx, defaults).await?;
                        tx.query("UPDATE tenancy_allocation SET customized=0").statement().await?;
                    }
                    (0, None, Some(profile)) => {
                        self.template.personalize(tx, profile).await?;
                        tx.query("UPDATE tenancy_allocation SET customized=1").statement().await?;
                    }
                    (-1..=1, None, None) => (),
                    (0..=1, _, _) if !native => (),
                    _ => return Err(invalid()),
                }
                Ok(())
            }).await
        }.await;
        connection.close().await;
        result
    }
}

impl<T: SqliteTemplate> Provisioner for SqliteFiles<T> {
    fn binding(&self, registry: &Arc<SqliteRegistry>) -> Result<String> {
        if !Arc::ptr_eq(registry, self.registry.legacy()?) {
            return Err(invalid());
        }
        Ok(self.binding.clone())
    }
    fn native_binding(&self, registry: &Arc<NativeRegistry>) -> Result<String> {
        match &self.registry {
            RegistryHandle::Native(store) if Arc::ptr_eq(store, registry) => {
                Ok(self.binding.clone())
            }
            _ => Err(invalid()),
        }
    }
    async fn prepare(&self, id: &TenantId, defaults: &TenantMetadata) -> Result<()> {
        self.apply(id, Some(defaults), None).await
    }
    async fn personalize(&self, id: &TenantId, metadata: &TenantMetadata) -> Result<()> {
        self.apply(id, None, Some(metadata)).await
    }
    async fn destroy(&self, permit: Removal<'_>) -> Result<()> {
        let id = permit.tenant_id();
        let path = self.file(id)?;
        if path.try_exists()? {
            self.apply(id, None, None).await?;
            fs::remove_file(self.file(id)?)?;
            permit.confirm_deleted();
        }
        Ok(())
    }
}

impl<T: SqliteTemplate> NativeMaintenance for SqliteFiles<T> {
    async fn execute_plan(
        &self,
        verifier: &crate::AuthorityVerifier,
        id: &TenantId,
        plan: &crate::database::maintenance::Plan<'_>,
    ) -> Result<crate::database::maintenance::Report> {
        self.verify_published(id).await?;
        let connection = private_connection(&self.file(id)?)?;
        let result = plan.execute_verified(verifier, id, &connection).await;
        connection.close().await;
        result
    }
}

impl<T: SqliteTemplate> NativePool<'_, SqliteFiles<T>> {
    /// Execute the existing migration plan under a revision-bound receipt.
    pub async fn migrate(
        &self,
        expected: &RegistryRevision,
        operation: laravel::str::Uuid,
        migrations: &crate::database::maintenance::TenantMigrations,
    ) -> Result<crate::persistent_registry::Recorded<crate::database::maintenance::Report>> {
        self.migrate_one(expected, operation, migrations).await
    }

    pub async fn catalog(&self, id: &TenantId) -> Result<TenantDatabases> {
        self.published(id).await?;
        self.backend.verify_published(id).await?;
        TenantDatabases::sqlite_native_writable(
            self.admission,
            [(id.clone(), "tenant".into(), self.backend.file(id)?)],
        )
        .await
    }
}

impl<T: SqliteTemplate> Pool<SqliteFiles<T>> {
    pub(crate) fn belongs_to(&self, registry: &Arc<SqliteRegistry>) -> bool {
        Arc::ptr_eq(&self.registry, registry)
    }

    /// Explicit IDs from the pool selector only. Pending files have no
    /// registry record, grant or routable identity. A claim cannot overlap.
    pub async fn migrate_allocation(
        &self,
        id: &TenantId,
        include_pending: bool,
        preview: bool,
        migrations: &[crate::database::maintenance::Migration],
    ) -> Result<crate::database::maintenance::Report> {
        use crate::database::maintenance::{Mode, Operation};
        self.maintain_allocation(
            id,
            include_pending,
            migrations,
            &[],
            Operation::Migrate,
            if preview { Mode::Preview } else { Mode::Apply },
        )
        .await
    }

    /// Run the configured manifest against one pool-owned allocation. Only
    /// migration supports pending files; all other operations require an
    /// active drained tenant. Destructive operations require confirmation.
    pub async fn maintain_allocation(
        &self,
        id: &TenantId,
        include_pending: bool,
        migrations: &[crate::database::maintenance::Migration],
        seeders: &[crate::database::maintenance::Seeder],
        operation: crate::database::maintenance::Operation,
        mode: crate::database::maintenance::Mode,
    ) -> Result<crate::database::maintenance::Report> {
        self.maintain_steps(
            id,
            include_pending,
            crate::database::maintenance::Steps::Reversible(migrations),
            seeders,
            operation,
            mode,
        )
        .await
    }

    pub(crate) async fn maintain_steps(
        &self,
        id: &TenantId,
        include_pending: bool,
        migrations: crate::database::maintenance::Steps<'_>,
        seeders: &[crate::database::maintenance::Seeder],
        operation: crate::database::maintenance::Operation,
        mode: crate::database::maintenance::Mode,
    ) -> Result<crate::database::maintenance::Report> {
        use crate::database::maintenance::{
            Mode, Operation, maintain_pool_file, record_transaction_result, recorded_fleet,
        };
        let preview = mode == Mode::Preview;
        if (include_pending && operation != Operation::Migrate)
            || (matches!(operation, Operation::RollbackLast | Operation::Fresh)
                && mode == Mode::Apply)
        {
            return Err(invalid());
        }
        let _guard = self.registry.lock_stopped_workers()?;
        let (owner, version) = self.registry
            .transact(async |tx| {
                // Reserve the registry writer before checking lifecycle state.
                if !preview {
                    tx.query("UPDATE tenancy_registry_meta SET schema_version = schema_version WHERE singleton = 1")
                        .statement()
                        .await?;
                }
                let allocation = slot(tx, &self.config.name, id).await?;
                let row = self.registry.read_record(tx, id).await?;
                match (allocation.stage.as_str(), row) {
                    ("active", Some(record)) => {
                        self.registry
                            .check_drained(tx, record.revision(), true, None)
                            .await?;
                        Ok((Some(record.revision().clone()), allocation.version))
                    }
                    ("ready", None) if include_pending && allocation.created > self.cutoff()? => {
                        if !preview {
                            DatabaseChange::allocation(id, allocation.version, DatabaseOperation::Migrate).before().await?;
                            transition(tx, &allocation, "preparing", EventKind::Preparing).await?;
                        }
                        Ok((None, allocation.version))
                    }
                    _ => Err(stale()),
                }
            })
            .await?;
        let maintain = async || {
            let connection = match self
                .backend
                .file(id)
                .and_then(|path| private_connection(&path))
            {
                Ok(connection) => connection,
                Err(error) => return Ok(Err(error)),
            };
            let marker = connection
                .query("SELECT customized FROM tenancy_allocation WHERE singleton=1 AND owner=?")
                .bind(format!(
                    "{}:{}",
                    self.backend.binding,
                    hex(&id.canonical_bytes())
                ))
                .scalar::<i64>()
                .await;
            if !matches!(marker, Ok(Some(0 | 1))) {
                connection.close().await;
                return Ok(Err(stale()));
            }
            maintain_pool_file(
                &self.registry,
                id,
                &connection,
                migrations,
                seeders,
                operation,
                mode,
            )
            .await
        };
        if preview {
            return maintain().await?;
        }
        if let Some(owner) = owner {
            let (receipt, result) = recorded_fleet(
                &self.registry,
                &[&owner],
                operation.into(),
                true,
                async |tx, receipts| {
                    let result = maintain().await;
                    record_transaction_result(tx, receipts[0], &result).await?;
                    // A lost acknowledgement must still roll back this outer
                    // transaction, leaving the original pending receipt intact.
                    Ok((receipts[0], result?))
                },
            )
            .await?;
            drop(_guard);
            let report = result?;
            DatabaseChange::registered(&owner, Some(receipt), operation.into())
                .confirmed(&report)
                .await;
            return Ok(report);
        }
        let result = maintain().await?;
        self.registry
            .transact(async |tx| {
                let allocation = slot(tx, &self.config.name, id).await?;
                if allocation.stage != "preparing" {
                    return Err(stale());
                }
                transition(tx, &allocation, "ready", EventKind::Ready).await
            })
            .await?;
        drop(_guard);
        let report = result?;
        DatabaseChange::allocation(id, version, DatabaseOperation::Migrate)
            .confirmed(&report)
            .await;
        Ok(report)
    }

    /// Open the Phase 3 durable catalog only for a committed active tenant.
    pub async fn catalog(&self, external: &str) -> Result<TenantDatabases> {
        let record = self.resolve(external).await?.ok_or_else(stale)?;
        let id = record.tenant_id();
        let path = self.backend.file(id)?;
        self.backend.apply(id, None, None).await?;
        TenantDatabases::sqlite_durable_writable(
            self.registry.clone(),
            [(id.clone(), "tenant".into(), path)],
        )
        .await
    }
}
