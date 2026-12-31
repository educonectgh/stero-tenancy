//! Offline reconciliation on one trusted local filesystem. No clock-based
//! expiry. A worker process can outlive its caller and its registry handle.
use super::RegistryError;
#[cfg(feature = "sqlite")]
use super::{RegistryRevision, SqliteRegistry, StoredRecord, Transaction};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

static WORKERS: LazyLock<Mutex<HashMap<PathBuf, File>>> = LazyLock::new(Default::default);

#[test]
fn worker_guard_rejects_replaced_or_aliased_files() -> laravel::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("worker.guard");
    let original = dir.path().join("original");
    std::fs::write(&path, "store")?;
    register_worker(&path, "store")?;
    register_worker(&path, "store")?;
    assert!(lock_stopped_workers(&path, "store").is_err());

    std::fs::rename(&path, &original)?;
    std::fs::write(&path, "store")?;
    assert!(register_worker(&path, "store").is_err());
    assert!(lock_stopped_workers(&path, "store").is_err());

    std::fs::remove_file(&path)?;
    std::os::unix::fs::symlink(&original, &path)?;
    assert!(checked_file(&path, "store").is_err());
    std::fs::remove_file(&path)?;
    std::fs::hard_link(&original, &path)?;
    assert!(checked_file(&path, "store").is_err());
    Ok(())
}

pub(super) fn guard(path: &Path, id: &str, create: bool) -> laravel::Result<PathBuf> {
    let guard = path
        .canonicalize()?
        .with_file_name(format!(".tenancy-{id}.guard"));
    if create {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&guard)?;
        file.write_all(id.as_bytes())?;
        file.sync_all()?;
    }
    checked_file(&guard, id)?;
    Ok(guard)
}

fn checked_file(path: &Path, id: &str) -> laravel::Result<File> {
    use rustix::fs::{Mode, OFlags, open};
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut file = File::from(open(path, flags, Mode::empty()).map_err(std::io::Error::from)?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() != id.len() as u64 {
        return Err(RegistryError::InvalidStore.into());
    }
    let mut contents = vec![0; id.len()];
    file.read_exact(&mut contents)?;
    if contents != id.as_bytes() {
        return Err(RegistryError::InvalidStore.into());
    }
    Ok(file)
}

/// An operations record in the trusted application's external audit system.
/// Positive opaque references only. Never put credentials in this journal.
#[derive(Clone, Copy)]
pub struct Reconciliation {
    pub operator: i64,
    pub evidence: i64,
}

#[cfg(feature = "sqlite")]
pub(super) async fn install(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(
        "CREATE TABLE tenancy_reconciled (
    lease_id TEXT PRIMARY KEY NOT NULL, identity BLOB NOT NULL,
    revision INTEGER NOT NULL, kind INTEGER NOT NULL,
    reviewed_revision INTEGER NOT NULL, operator INTEGER NOT NULL,
    evidence INTEGER NOT NULL, archived_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
 )",
    )
    .statement()
    .await?;
    Ok(())
}

#[cfg(feature = "sqlite")]
impl SqliteRegistry {
    /// Keep offline recovery mutually exclusive with in-flight fleet operations.
    #[cfg(unix)]
    pub(super) fn lock_provisioning(&self) -> laravel::Result<File> {
        self.authority.require_central()?;
        let guard = checked_file(&self.guard, &self.registry_id)?;
        guard
            .try_lock_shared()
            .map_err(|_| RegistryError::DrainPending)?;
        Ok(guard)
    }

    pub(crate) fn lock_stopped_workers(&self) -> laravel::Result<File> {
        self.authority.require_central()?;
        lock_stopped_workers(&self.guard, &self.registry_id)
    }

    pub(super) fn register_worker(&self) -> laravel::Result<()> {
        register_worker(&self.guard, &self.registry_id)
    }
}

pub(super) fn lock_stopped_workers(path: &Path, id: &str) -> laravel::Result<File> {
    let exclusive = checked_file(path, id)?;
    // A replaced path cannot prove that this process released its original lock.
    if WORKERS
        .lock()
        .map_err(|_| RegistryError::InvalidStore)?
        .contains_key(path)
    {
        return Err(RegistryError::DrainPending.into());
    }
    exclusive
        .try_lock()
        .map_err(|_| RegistryError::DrainPending)?;
    Ok(exclusive)
}

pub(super) fn register_worker(path: &Path, id: &str) -> laravel::Result<()> {
    let file = checked_file(path, id)?;
    let mut guards = WORKERS.lock().map_err(|_| RegistryError::InvalidStore)?;
    if let Some(held) = guards.get(path) {
        let current = file.metadata()?;
        let original = held.metadata()?;
        if (current.dev(), current.ino()) != (original.dev(), original.ino()) {
            return Err(RegistryError::InvalidStore.into());
        }
    } else {
        // Never evict a live worker lock. Cap per-process file use.
        if guards.len() >= 256 {
            return Err(RegistryError::InvalidStore.into());
        }
        file.try_lock_shared()
            .map_err(|_| RegistryError::DrainPending)?;
        guards.insert(path.to_owned(), file);
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
impl SqliteRegistry {
    /// Maintenance only. First rotate or retire, stop all durable workers and
    /// verify ALL effects of prior revisions against an external incident record.
    /// A successful archive releases stale leases without replaying any writes.
    pub async fn reconcile_stopped_workers(
        &self,
        expected: &RegistryRevision,
        review: Reconciliation,
    ) -> laravel::Result<u64> {
        let attempt = self.authority.attempt(
            crate::audit::Action::Reconcile,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(self.try_reconcile_stopped_workers(expected, review).await)
    }

    async fn try_reconcile_stopped_workers(
        &self,
        expected: &RegistryRevision,
        review: Reconciliation,
    ) -> laravel::Result<u64> {
        self.authority.require_central()?;
        self.verify_store_revision(expected)?;
        if review.operator <= 0 || review.evidence <= 0 {
            return Err(RegistryError::InvalidReview.into());
        }
        let _exclusive = self.lock_stopped_workers()?;
        self.transact(async |tx| self.archive(tx, expected, review).await)
            .await
    }

    async fn archive(
        &self,
        tx: &mut Transaction<'_>,
        expected: &RegistryRevision,
        review: Reconciliation,
    ) -> laravel::Result<u64> {
        let record = tx
            .query(
                "SELECT identity, revision, active, metadata
             FROM tenancy_registry WHERE identity = ?",
            )
            .bind(expected.tenant_id().canonical_bytes())
            .select_one_as::<StoredRecord>()
            .await?
            .ok_or(RegistryError::StaleRevision)?
            .validate(&self.registry_id)?;
        if record.revision() != expected {
            return Err(RegistryError::StaleRevision.into());
        }
        let total = tx
            .query("SELECT COUNT(*) FROM tenancy_registry_leases WHERE identity = ?")
            .bind(expected.tenant_id().canonical_bytes())
            .scalar::<i64>()
            .await?
            .ok_or(RegistryError::InvalidLease)?;
        if total <= 0 {
            return Err(RegistryError::InvalidLease.into());
        }
        let archived = tx
            .query(
                "INSERT INTO tenancy_reconciled
             (lease_id, identity, revision, kind, reviewed_revision, operator, evidence)
             SELECT lease_id, identity, revision, kind, ?, ?, ? FROM tenancy_registry_leases
             WHERE identity = ? AND revision < ?",
            )
            .bind(expected.number())
            .bind(review.operator)
            .bind(review.evidence)
            .bind(expected.tenant_id().canonical_bytes())
            .bind(expected.number())
            .insert()
            .await?
            .rows_affected();
        if archived != total as u64 {
            return Err(RegistryError::InvalidLease.into());
        }
        let removed = tx
            .query("DELETE FROM tenancy_registry_leases WHERE identity = ? AND revision < ?")
            .bind(expected.tenant_id().canonical_bytes())
            .bind(expected.number())
            .delete()
            .await?;
        if removed != archived {
            return Err(RegistryError::InvalidLease.into());
        }
        Ok(removed)
    }
}
