//! Native durable lease primitives for V2 and later. Only V5 supports
//! explicit runtime admission. No expiry or
//! automatic cleanup: an uncertain native effect may outlive its caller.

use super::{FLEET_VERSION, LEASE_VERSION, NativeRegistry, RECEIPT_VERSION, key};
use crate::{
    ScopeError, TenantId, TenantSnapshot,
    persistent_registry::{
        AdmissionStore, DrainStatus, Lease, RegistryError, RegistryRecord, RegistryRevision,
        generation,
    },
    scope::within_tenant,
};
use laravel::{
    db::{Driver, FromRow, Transaction},
    str::Uuid,
};

pub(super) async fn verify_schema(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    let indexes = tx.schema().indexes("tenancy_native_leases").await?;
    if !indexes
        .iter()
        .any(|index| !index.unique && index.columns == ["identity_hash", "revision", "kind"])
    {
        return Err(RegistryError::InvalidStore.into());
    }
    let valid = match tx.driver() {
        Driver::Sqlite => {
            tx.query("SELECT COUNT(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name='tenancy_native_leases'").scalar::<i64>().await? == Some(0)
            && tx.query("SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name='tenancy_native_leases' AND lower(sql) NOT LIKE '%check%' AND lower(sql) NOT LIKE '%collate%' AND lower(sql) NOT LIKE '%generated%' AND lower(sql) NOT LIKE '%conflict%'").scalar::<i64>().await? == Some(1)
        }
        Driver::Postgres => {
            tx.query("SELECT count(*) FROM pg_catalog.pg_class c
                WHERE c.relnamespace='public'::regnamespace AND c.relname='tenancy_native_leases'
                AND c.relkind='r' AND NOT c.relispartition AND NOT c.relrowsecurity AND c.relowner=current_user::regrole
                AND NOT EXISTS (SELECT FROM pg_catalog.pg_trigger WHERE tgrelid=c.oid AND NOT tgisinternal)
                AND NOT EXISTS (SELECT FROM pg_catalog.pg_constraint WHERE conrelid=c.oid AND (contype='c' OR NOT convalidated OR condeferrable))
                AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid=c.oid AND attgenerated<>'')
                AND NOT EXISTS (SELECT FROM pg_catalog.pg_inherits WHERE inhrelid=c.oid OR inhparent=c.oid)
                AND NOT EXISTS (SELECT FROM pg_catalog.pg_rewrite WHERE ev_class=c.oid)").scalar::<i64>().await? == Some(1)
        }
        Driver::MySql | Driver::MariaDb => {
            crate::provider::central::require_trigger_visibility(tx).await?;
            tx.query("SELECT COUNT(*) FROM information_schema.tables t WHERE t.table_schema=DATABASE()
                AND t.table_name='tenancy_native_leases' AND t.engine='InnoDB' AND t.table_type='BASE TABLE' AND @@foreign_key_checks=1
                AND NOT EXISTS (SELECT 1 FROM information_schema.triggers WHERE event_object_schema=DATABASE() AND event_object_table=t.table_name)
                AND NOT EXISTS (SELECT 1 FROM information_schema.table_constraints k WHERE k.table_schema=DATABASE() AND k.table_name=t.table_name AND k.constraint_type='CHECK')
                AND NOT EXISTS (SELECT 1 FROM information_schema.statistics s WHERE s.table_schema=DATABASE() AND s.table_name=t.table_name AND s.sub_part IS NOT NULL)
                AND NOT EXISTS (SELECT 1 FROM information_schema.columns a WHERE a.table_schema=DATABASE() AND a.table_name=t.table_name AND a.extra LIKE '%GENERATED%')").scalar::<i64>().await? == Some(1)
        }
    };
    if !valid {
        return Err(RegistryError::InvalidStore.into());
    }
    Ok(())
}

#[derive(FromRow, serde::Serialize)]
struct LeaseRow {
    lease_id: String,
    identity_hash: String,
    revision: i64,
    kind: i64,
    parent: String,
}

fn canonical_uuid(value: &str) -> bool {
    value
        .parse::<Uuid>()
        .is_ok_and(|uuid| uuid.to_string() == value)
}

impl LeaseRow {
    fn validate(&self, current: &RegistryRevision) -> laravel::Result<()> {
        if self.identity_hash != key(current.tenant_id())
            || self.revision <= 0
            || self.revision > current.number()
            || !canonical_uuid(&self.lease_id)
            || match self.kind {
                0 => !self.parent.is_empty(),
                1 => self.parent == self.lease_id || !canonical_uuid(&self.parent),
                _ => true,
            }
        {
            return Err(RegistryError::CorruptRecord.into());
        }
        Ok(())
    }

    fn matches(&self, lease: &Lease) -> bool {
        self.lease_id == lease.id
            && self.identity_hash == key(lease.revision().tenant_id())
            && self.revision == lease.revision().number()
            && self.kind == lease.kind()
            && self.parent == lease.parent
    }
}

impl NativeRegistry {
    /// Offline V5 recovery. First rotate or retire, stop all workers, and
    /// independently verify that every external operation has settled.
    pub async fn reconcile_stopped_workers(
        &self,
        expected: &RegistryRevision,
        review: crate::persistent_registry::Reconciliation,
    ) -> laravel::Result<u64> {
        let attempt = self.authority.attempt(
            crate::audit::Action::Reconcile,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(async {
            self.check_revision(expected)?;
            if review.operator <= 0 || review.evidence <= 0 {
                return Err(RegistryError::InvalidReview.into());
            }
            let _exclusive = self.lock_stopped_workers()?;
            self.transact(true, async |tx| {
                let id = expected.tenant_id();
                let current = self.read(tx,id).await?.ok_or(RegistryError::StaleRevision)?;
                if current.revision() != expected { return Err(RegistryError::StaleRevision.into()); }
                let rows = self.lease_rows(tx, expected).await?;
                if rows.is_empty() || rows.iter().any(|r| r.revision >= expected.number()) {
                    return Err(RegistryError::InvalidLease.into());
                }
                self.protection.record_review(serde_json::json!({
                    "store": self.store, "revision": expected.number(), "leases": rows,
                    "operator": review.operator, "evidence": review.evidence
                }))?;
                let count = tx.query(match tx.driver() {
                    Driver::Postgres => "DELETE FROM tenancy_native_leases WHERE identity_hash=$1 AND revision<$2",
                    _ => "DELETE FROM tenancy_native_leases WHERE identity_hash=? AND revision<?",
                }).bind(key(id)).bind(expected.number()).delete().await?;
                if count != rows.len() as u64 { return Err(RegistryError::InvalidLease.into()); }
                self.require_drained(tx,expected).await?;
                Ok(count)
            }).await
        }.await)
    }

    fn require_lease_schema(&self) -> laravel::Result<()> {
        if self.version < LEASE_VERSION {
            return Err(RegistryError::InvalidStore.into());
        }
        Ok(())
    }

    fn check_owner(
        &self,
        owner: &TenantSnapshot,
        expected: &RegistryRevision,
    ) -> laravel::Result<()> {
        self.require_lease_schema()?;
        owner.require_current()?;
        if !owner.issued_by(&self.authority) || owner.tenant_id() != expected.tenant_id() {
            return Err(ScopeError::Conflict.into());
        }
        if expected.registry_id != self.store {
            return Err(RegistryError::ForeignStore.into());
        }
        Ok(())
    }

    pub(crate) async fn lease_transaction<T>(
        &self,
        owner: &TenantSnapshot,
        expected: &RegistryRevision,
        operation: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        self.check_owner(owner, expected)?;
        within_tenant(
            owner,
            Box::pin(self.guarded_transaction(true, async |tx| {
                let value = operation(tx).await?;
                owner.require_current()?;
                Ok(value)
            })),
        )
        .await?
    }

    pub(crate) async fn execution_domains(
        &self,
        owner: &TenantSnapshot,
        lease: &Lease,
    ) -> laravel::Result<Vec<String>> {
        lease.owner.require_current()?;
        self.lease_transaction(owner, lease.revision(), async |tx| {
            self.checked_execution(tx, lease, false).await?;
            self.names(tx, lease.revision().tenant_id()).await
        })
        .await
    }

    async fn checked_execution(
        &self,
        tx: &mut Transaction<'_>,
        lease: &Lease,
        settled: bool,
    ) -> laravel::Result<RegistryRecord> {
        let current = self.active_for_lease(tx, lease.revision()).await?;
        let rows = self.lease_rows(tx, current.revision()).await?;
        if lease.kind() != 0 || !rows.iter().any(|row| row.matches(lease)) {
            return Err(RegistryError::InvalidLease.into());
        }
        if settled
            && rows
                .iter()
                .any(|row| row.kind == 1 && row.parent == lease.id)
        {
            return Err(RegistryError::DrainPending.into());
        }
        Ok(current)
    }

    async fn lease_rows(
        &self,
        tx: &mut Transaction<'_>,
        current: &RegistryRevision,
    ) -> laravel::Result<Vec<LeaseRow>> {
        let rows = tx.query(match tx.driver() {
            Driver::Postgres => "SELECT lease_id, identity_hash, revision, kind, parent FROM tenancy_native_leases WHERE identity_hash=$1",
            _ => "SELECT lease_id, identity_hash, revision, kind, parent FROM tenancy_native_leases WHERE identity_hash=?",
        })
        .bind(key(current.tenant_id())).select_as::<LeaseRow>().await?;
        for row in &rows {
            row.validate(current)?;
        }
        Ok(rows)
    }

    pub(crate) async fn active_for_lease(
        &self,
        tx: &mut Transaction<'_>,
        expected: &RegistryRevision,
    ) -> laravel::Result<RegistryRecord> {
        self.read(tx, expected.tenant_id())
            .await?
            .filter(|row| row.is_active() && row.revision() == expected)
            .ok_or_else(|| RegistryError::StaleRevision.into())
    }

    pub(super) async fn require_drained(
        &self,
        tx: &mut Transaction<'_>,
        current: &RegistryRevision,
    ) -> laravel::Result<()> {
        if !self.lease_rows(tx, current).await?.is_empty() {
            return Err(RegistryError::DrainPending.into());
        }
        Ok(())
    }

    /// Central observation only. An empty drain is not permission to
    /// provision, delete, reassign, or reconcile resources.
    pub async fn drain_status(&self, id: &TenantId) -> laravel::Result<DrainStatus> {
        self.require_lease_schema()?;
        self.transact(true, async |tx| {
            let current = self
                .read(tx, id)
                .await?
                .ok_or(RegistryError::StaleRevision)?;
            let rows = self.lease_rows(tx, current.revision()).await?;
            let executions = i64::try_from(rows.iter().filter(|row| row.kind == 0).count())?;
            let operations = i64::try_from(rows.iter().filter(|row| row.kind == 1).count())?;
            let stale = i64::try_from(
                rows.iter()
                    .filter(|row| row.revision != current.revision().number())
                    .count(),
            )?;
            Ok(DrainStatus {
                executions,
                operations,
                stale,
            })
        })
        .await
    }

    async fn acquire(
        &self,
        owner: &TenantSnapshot,
        expected: &RegistryRevision,
        parent: Option<&Lease>,
    ) -> laravel::Result<Lease> {
        if expected.number() == i64::MAX {
            return Err(RegistryError::RevisionExhausted.into());
        }
        self.lease_transaction(owner, expected, async |tx| {
            let current = self.active_for_lease(tx, expected).await?;
            if self.version >= RECEIPT_VERSION {
                self.require_no_unresolved_receipt(tx, &current).await?;
            }
            if self.version >= FLEET_VERSION && self.maintenance_enabled(tx, expected.tenant_id()).await? {
                return Err(RegistryError::Maintenance.into());
            }
            let rows = self.lease_rows(tx, expected).await?;
            if let Some(parent) = parent {
                if parent.kind() != 0 || !rows.iter().any(|row| row.matches(parent)) {
                    return Err(RegistryError::InvalidLease.into());
                }
            } else if rows.iter().any(|row| row.revision != expected.number()) {
                return Err(RegistryError::DrainPending.into());
            }
            let lease = Lease {
                owner: owner.clone(),
                id: generation::new_registry_id()?,
                revision: expected.clone(),
                parent: parent.map_or_else(String::new, |lease| lease.id.clone()),
            };
            tx.query(match tx.driver() {
                Driver::Postgres => "INSERT INTO tenancy_native_leases (lease_id, identity_hash, revision, kind, parent) VALUES ($1,$2,$3,$4,$5)",
                _ => "INSERT INTO tenancy_native_leases (lease_id, identity_hash, revision, kind, parent) VALUES (?,?,?,?,?)",
            })
            .bind(lease.id.as_str())
            .bind(key(expected.tenant_id()))
            .bind(expected.number())
            .bind(lease.kind())
            .bind(lease.parent.as_str())
            .statement().await?;
            if !self.lease_rows(tx, expected).await?.iter().any(|row| row.matches(&lease)) {
                return Err(RegistryError::CorruptRecord.into());
            }
            Ok(lease)
        }).await
    }
}

impl AdmissionStore for NativeRegistry {
    async fn acquire_execution(
        &self,
        owner: &TenantSnapshot,
        expected: &RegistryRevision,
        bypass: Option<[u8; 32]>,
    ) -> laravel::Result<Lease> {
        // Maintenance/fleet and receipt checks are not implemented in V2.
        // No maintenance exception may be silently accepted.
        if bypass.is_some() {
            return Err(RegistryError::Maintenance.into());
        }
        self.acquire(owner, expected, None).await
    }

    async fn acquire_operation(
        &self,
        owner: &TenantSnapshot,
        execution: &Lease,
    ) -> laravel::Result<Lease> {
        execution.owner.require_current()?;
        self.acquire(owner, execution.revision(), Some(execution))
            .await
    }

    async fn read_for_execution(
        &self,
        owner: &TenantSnapshot,
        lease: &Lease,
        settled: bool,
    ) -> laravel::Result<RegistryRecord> {
        lease.owner.require_current()?;
        self.lease_transaction(owner, lease.revision(), async |tx| {
            self.checked_execution(tx, lease, settled).await
        })
        .await
    }

    async fn finish_lease(&self, owner: &TenantSnapshot, lease: &Lease) -> laravel::Result<()> {
        // Already admitted work can settle after durable rotate/retire. Do
        // not require active revision here, and never release on Drop.
        lease.owner.require_current()?;
        self.lease_transaction(owner, lease.revision(), async |tx| {
            let current = self.read(tx, lease.revision().tenant_id()).await?.ok_or(RegistryError::StaleRevision)?;
            let rows = self.lease_rows(tx, current.revision()).await?;
            if !rows.iter().any(|row| row.matches(lease)) {
                return Err(RegistryError::InvalidLease.into());
            }
            let removed = tx.query(match tx.driver() {
                Driver::Postgres => "DELETE FROM tenancy_native_leases WHERE lease_id=$1 AND identity_hash=$2 AND revision=$3 AND kind=$4 AND parent=$5",
                _ => "DELETE FROM tenancy_native_leases WHERE lease_id=? AND identity_hash=? AND revision=? AND kind=? AND parent=?",
            })
            .bind(lease.id.as_str())
            .bind(key(lease.revision().tenant_id()))
            .bind(lease.revision().number())
            .bind(lease.kind())
            .bind(lease.parent.as_str())
            .delete().await?;
            if removed != 1 {
                return Err(RegistryError::InvalidLease.into());
            }
            Ok(())
        }).await
    }
}

#[cfg(all(test, feature = "sqlite"))]
#[path = "lease_tests.rs"]
mod tests;
