//! Private durable lease primitives. Every admission and lifecycle mutation
//! serializes on the native SQLite writer, without holding a central lock
//! across a tenant database operation.

use laravel::db::Transaction;

use crate::{ScopeError, TenantId, TenantSnapshot, scope::within_tenant};

use super::{
    RegistryError, RegistryRecord, RegistryRevision, SqliteRegistry, StoredRecord, generation,
    read_store,
};

/// Outstanding execution and operation leases. A retired or rotated tenant
/// may still have already-admitted work. Never infer completion from elapsed
/// time, cancellation or a failed client response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrainStatus {
    pub executions: i64,
    pub operations: i64,
    pub stale: i64,
}

impl DrainStatus {
    pub fn is_drained(&self) -> bool {
        self.executions == 0 && self.operations == 0
    }
}

/// A private, single-release token. No Drop release: native finalization can
/// outlive a cancelled future. An uncertain lease remains for reconciliation.
pub(crate) struct Lease {
    // Store and revision can match across issuers and local incarnations.
    pub(super) owner: TenantSnapshot,
    pub(super) id: String,
    pub(super) revision: RegistryRevision,
    pub(super) parent: String,
}

impl Lease {
    pub(crate) fn revision(&self) -> &RegistryRevision {
        &self.revision
    }

    pub(super) fn kind(&self) -> i64 {
        if self.parent.is_empty() { 0 } else { 1 }
    }
}

impl SqliteRegistry {
    pub(crate) async fn while_drained<T, F>(
        &self,
        expected: &RegistryRevision,
        active: bool,
        operation_id: Option<laravel::str::Uuid>,
        operation: F,
    ) -> laravel::Result<T>
    where
        F: Future<Output = laravel::Result<T>>,
    {
        self.verify_store_revision(expected)?;
        self.transact(async |tx| {
            self.check_drained(tx, expected, active, operation_id)
                .await?;
            operation.await
        })
        .await
    }

    pub(crate) async fn check_drained(
        &self,
        tx: &mut Transaction<'_>,
        expected: &RegistryRevision,
        active: bool,
        operation_id: Option<laravel::str::Uuid>,
    ) -> laravel::Result<()> {
        self.verify_store_revision(expected)?;
        let record = self
            .read_record(tx, expected.tenant_id())
            .await?
            .ok_or(RegistryError::StaleRevision)?;
        if record.is_active() != active || record.revision() != expected {
            return Err(RegistryError::StaleRevision.into());
        }
        super::database_events::require_no_pending_database_event(
            tx,
            expected.tenant_id(),
            operation_id,
        )
        .await?;
        let outstanding = tx
            .query("SELECT COUNT(*) FROM tenancy_registry_leases WHERE identity = ?")
            .bind(expected.tenant_id().canonical_bytes())
            .scalar::<i64>()
            .await?;
        if outstanding != Some(0) {
            return Err(RegistryError::DrainPending.into());
        }
        Ok(())
    }

    pub(crate) async fn read_for_execution(
        &self,
        owner: &TenantSnapshot,
        lease: &Lease,
        settled: bool,
    ) -> laravel::Result<RegistryRecord> {
        let expected = lease.revision();
        lease.owner.require_current()?;
        self.check_owner(owner, expected)?;
        self.tenant_transaction(owner, async |tx| {
            if lease.kind() != 0
                || tx
                    .query("SELECT COUNT(*) FROM tenancy_registry_leases
                        WHERE lease_id = ? AND identity = ? AND revision = ? AND kind = 0 AND parent = ''")
                    .bind(lease.id.as_str())
                    .bind(expected.tenant_id().canonical_bytes())
                    .bind(expected.number())
                    .scalar::<i64>()
                    .await? != Some(1)
            {
                return Err(RegistryError::InvalidLease.into());
            }
            let record = self
                .read_record(tx, expected.tenant_id())
                .await?
                .filter(|record| record.is_active() && record.revision() == expected)
                .ok_or(RegistryError::StaleRevision)?;
            if settled
                && tx
                    .query(
                        "SELECT 1 FROM tenancy_registry_leases
                WHERE identity=? AND parent=? AND kind=1 LIMIT 1",
                    )
                    .bind(expected.tenant_id().canonical_bytes())
                    .bind(&lease.id)
                    .scalar::<i64>()
                    .await?
                    .is_some()
            {
                return Err(RegistryError::DrainPending.into());
            }
            Ok(record)
        })
        .await
    }

    /// Observe durable drain state from the registry's bound central scope.
    /// Includes leases of retired generations and cancelled/uncertain work.
    pub async fn drain_status(&self, id: &TenantId) -> laravel::Result<DrainStatus> {
        self.transact(async |tx| {
            let record = tx
                .query(
                    "SELECT identity, revision, active, metadata FROM tenancy_registry WHERE identity = ?",
                )
                .bind(id.canonical_bytes())
                .select_one_as::<StoredRecord>()
                .await?
                .ok_or(RegistryError::StaleRevision)?
                .validate(&self.registry_id)?;
            if record.tenant_id() != id {
                return Err(RegistryError::CorruptRecord.into());
            }
            let executions = tx
                .query("SELECT COUNT(*) FROM tenancy_registry_leases WHERE identity = ? AND kind = 0")
                .bind(id.canonical_bytes())
                .scalar::<i64>()
                .await?
                .ok_or(RegistryError::CorruptRecord)?;
            let operations = tx
                .query("SELECT COUNT(*) FROM tenancy_registry_leases WHERE identity = ? AND kind = 1")
                .bind(id.canonical_bytes())
                .scalar::<i64>()
                .await?
                .ok_or(RegistryError::CorruptRecord)?;
            let stale = stale_count(tx, record.revision()).await?;
            Ok(DrainStatus { executions, operations, stale })
        })
        .await
    }

    pub(crate) async fn acquire_execution(
        &self,
        owner: &TenantSnapshot,
        revision: &RegistryRevision,
        bypass: Option<[u8; 32]>,
    ) -> laravel::Result<Lease> {
        self.check_owner(owner, revision)?;
        self.register_worker()?;
        self.acquire(owner, revision, None, bypass).await
    }

    pub(crate) async fn acquire_operation(
        &self,
        owner: &TenantSnapshot,
        execution: &Lease,
    ) -> laravel::Result<Lease> {
        if execution.kind() != 0 {
            return Err(RegistryError::InvalidLease.into());
        }
        execution.owner.require_current()?;
        self.acquire(owner, execution.revision(), Some(execution), None)
            .await
    }

    async fn acquire(
        &self,
        owner: &TenantSnapshot,
        expected: &RegistryRevision,
        parent: Option<&Lease>,
        bypass: Option<[u8; 32]>,
    ) -> laravel::Result<Lease> {
        self.check_owner(owner, expected)?;
        if expected.number() == i64::MAX {
            return Err(RegistryError::RevisionExhausted.into());
        }

        self.tenant_transaction(owner, async |tx| {
            // This transaction is the admission linearization point relative
            // to rotate/retire; an invalidation delivery channel isn't needed.
            let current = tx
                .query(
                    "SELECT identity, revision, active, metadata FROM tenancy_registry WHERE identity = ?",
                )
                .bind(expected.tenant_id().canonical_bytes())
                .select_one_as::<StoredRecord>()
                .await?
                .ok_or(RegistryError::StaleRevision)?
                .validate(&self.registry_id)?;
            if !current.is_active() || current.revision() != expected {
                return Err(RegistryError::StaleRevision.into());
            }
            super::database_events::require_no_pending_database_event(tx, expected.tenant_id(), None).await?;
            if let Some(parent) = parent {
                let count = tx
                    .query(
                        "SELECT COUNT(*) FROM tenancy_registry_leases
                         WHERE lease_id = ? AND identity = ? AND revision = ? AND kind = 0 AND parent = ''",
                    )
                    .bind(parent.id.as_str())
                    .bind(expected.tenant_id().canonical_bytes())
                    .bind(expected.number())
                    .scalar::<i64>()
                    .await?;
                if count != Some(1) {
                    return Err(RegistryError::InvalidLease.into());
                }
            } else if stale_count(tx, expected).await? != 0 {
                // No new incarnation runs while older work remains unresolved.
                return Err(RegistryError::DrainPending.into());
            }
            if parent.is_none(){super::fleet::admit(tx,expected,bypass).await?;}
            let lease = Lease {
                owner: owner.clone(),
                id: generation::new_registry_id()?,
                revision: expected.clone(),
                parent: parent.map_or_else(String::new, |lease| lease.id.clone()),
            };
            tx.query(
                "INSERT INTO tenancy_registry_leases (lease_id, identity, revision, kind, parent)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(lease.id.as_str())
            .bind(expected.tenant_id().canonical_bytes())
            .bind(expected.number())
            .bind(lease.kind())
            .bind(lease.parent.as_str())
            .statement()
            .await?;
            Ok(lease)
        })
        .await
    }

    /// Finish only a previously admitted operation that has definitely
    /// completed. Rotation/retirement does not prevent old work settling.
    pub(crate) async fn finish_lease(
        &self,
        owner: &TenantSnapshot,
        lease: &Lease,
    ) -> laravel::Result<()> {
        self.check_owner(owner, lease.revision())?;
        lease.owner.require_current()?;
        self.tenant_transaction(owner, async |tx| {
            let removed = tx
                .query(
                    "DELETE FROM tenancy_registry_leases WHERE lease_id = ? AND identity = ?
                     AND revision = ? AND kind = ? AND parent = ?",
                )
                .bind(lease.id.as_str())
                .bind(lease.revision.tenant_id().canonical_bytes())
                .bind(lease.revision.number())
                .bind(lease.kind())
                .bind(lease.parent.as_str())
                .delete()
                .await?;
            if removed != 1 {
                return Err(RegistryError::InvalidLease.into());
            }
            Ok(())
        })
        .await
    }

    fn check_owner(
        &self,
        owner: &TenantSnapshot,
        revision: &RegistryRevision,
    ) -> laravel::Result<()> {
        owner.require_current()?;
        if !owner.issued_by(&self.authority) || owner.tenant_id() != revision.tenant_id() {
            return Err(ScopeError::Conflict.into());
        }
        self.verify_store_revision(revision)?;
        Ok(())
    }

    // The private lease operation is narrowly scoped to the already
    // authorized tenant/issuer. It does not issue or enter a central grant,
    // expose a general SQL handle or allow arbitrary registry mutations.
    pub(crate) async fn tenant_transaction<T, F>(
        &self,
        owner: &TenantSnapshot,
        operation: F,
    ) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    {
        let transaction = Box::pin(self.connection.transaction(async |tx| {
            if read_store(tx).await? != self.registry_id {
                return Err(RegistryError::ForeignStore.into());
            }
            let value = operation(tx).await?;
            owner.require_current()?;
            Ok(value)
        }));
        within_tenant(owner, transaction).await?
    }
}

async fn stale_count(
    tx: &mut Transaction<'_>,
    revision: &RegistryRevision,
) -> laravel::Result<i64> {
    Ok(tx
        .query("SELECT COUNT(*) FROM tenancy_registry_leases WHERE identity = ? AND revision <> ?")
        .bind(revision.tenant_id().canonical_bytes())
        .bind(revision.number())
        .scalar::<i64>()
        .await?
        .ok_or(RegistryError::CorruptRecord)?)
}
