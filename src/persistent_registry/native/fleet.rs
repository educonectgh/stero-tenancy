//! Native central fleet state. Pending reservation is distinct from an
//! active tenant; physical provisioning and cleanup need recorded effects.
use super::{FLEET_VERSION, NativeRegistry, decode, hex, key};
use crate::{
    TenantId,
    audit::Action,
    persistent_registry::{RegistryError, RegistryRecord, RegistryRevision, TenantMetadata},
};
use crate::{
    database::events::DatabaseChange,
    events::{
        CreatingPendingTenant, PendingTenantCreated, PendingTenantPulled, PullingPendingTenant,
    },
    persistent_registry::{
        DatabaseOperation,
        lifecycle::{self, dispatch_committed, proposal},
    },
};
use laravel::{
    db::{Driver, FromRow, Transaction},
    str::Uuid,
};

pub(super) async fn verify_schema(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    use laravel::db::schema::ReferentialAction::{NoAction, Restrict};
    let keys = tx
        .schema()
        .foreign_keys("tenancy_native_maintenance")
        .await?;
    if keys.len() != 1
        || !matches!(keys[0].on_delete, NoAction | Restrict)
        || !matches!(keys[0].on_update, NoAction | Restrict)
        || keys[0].columns != ["identity_hash"]
        || keys[0].foreign_table != "tenancy_identities"
        || keys[0].foreign_columns != ["identity_hash"]
        || !tx
            .schema()
            .foreign_keys("tenancy_native_pending")
            .await?
            .is_empty()
    {
        return Err(RegistryError::InvalidStore.into());
    }
    let valid = match tx.driver() {
        Driver::Sqlite => {
            tx.query("SELECT COUNT(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name IN ('tenancy_native_pending','tenancy_native_maintenance')").scalar::<i64>().await? == Some(0)
            && tx.query("SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name IN ('tenancy_native_pending','tenancy_native_maintenance') AND lower(sql) NOT LIKE '%check%' AND lower(sql) NOT LIKE '%collate%' AND lower(sql) NOT LIKE '%generated%' AND lower(sql) NOT LIKE '%conflict%'").scalar::<i64>().await? == Some(2)
        }
        Driver::Postgres => tx.query("SELECT count(*) FROM pg_catalog.pg_class c
            WHERE c.relnamespace='public'::regnamespace AND c.relname IN ('tenancy_native_pending','tenancy_native_maintenance')
            AND c.relkind='r' AND NOT c.relispartition AND NOT c.relrowsecurity AND c.relowner=current_user::regrole
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_trigger WHERE tgrelid=c.oid AND NOT tgisinternal)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_constraint WHERE conrelid=c.oid AND (contype='c' OR NOT convalidated OR condeferrable))
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid=c.oid AND attgenerated<>'')
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_inherits WHERE inhrelid=c.oid OR inhparent=c.oid)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_rewrite WHERE ev_class=c.oid)").scalar::<i64>().await? == Some(2),
        Driver::MySql | Driver::MariaDb => {
            crate::provider::central::require_trigger_visibility(tx).await?;
            tx.query("SELECT COUNT(*) FROM information_schema.tables t WHERE t.table_schema = DATABASE()
                AND t.table_name IN ('tenancy_native_pending','tenancy_native_maintenance') AND t.engine = 'InnoDB' AND t.table_type='BASE TABLE' AND @@foreign_key_checks=1
                AND NOT EXISTS (SELECT 1 FROM information_schema.triggers WHERE event_object_schema=DATABASE() AND event_object_table=t.table_name)
                AND NOT EXISTS (SELECT 1 FROM information_schema.table_constraints k WHERE k.table_schema=DATABASE() AND k.table_name=t.table_name AND k.constraint_type='CHECK')
                AND NOT EXISTS (SELECT 1 FROM information_schema.statistics s WHERE s.table_schema=DATABASE() AND s.table_name=t.table_name AND s.sub_part IS NOT NULL)
                AND NOT EXISTS (SELECT 1 FROM information_schema.columns a WHERE a.table_schema=DATABASE() AND a.table_name=t.table_name AND a.extra LIKE '%GENERATED%')").scalar::<i64>().await? == Some(2)
        }
    };
    if !valid {
        return Err(RegistryError::InvalidStore.into());
    }
    Ok(())
}

pub(super) async fn require_empty(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for sql in [
        "SELECT COUNT(*) FROM tenancy_native_pending",
        "SELECT COUNT(*) FROM tenancy_native_maintenance",
    ] {
        if tx.query(sql).scalar::<i64>().await? != Some(0) {
            return Err(RegistryError::InvalidStore.into());
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
pub enum NativePendingState {
    Reserved = 0,
    Cancelled = 1,
    Preparing = 2,
    Ready = 3,
    Personalizing = 4,
    Published = 5,
    Failed = 6,
    Cleaning = 7,
    Cleaned = 8,
}

/// Opaque store-bound pending revision. This is not a grant, a registry
/// record, a provisioned resource, or proof of any external effect.
#[derive(Clone, PartialEq, Eq)]
pub struct NativePending {
    store: String,
    tenant: TenantId,
    request: Uuid,
    binding: String,
    metadata: TenantMetadata,
    revision: i64,
    state: NativePendingState,
}

impl NativePending {
    pub(crate) fn matches_binding(&self, digest: &[u8; 32]) -> bool {
        self.binding == hex(digest)
    }

    pub fn tenant_id(&self) -> &TenantId {
        &self.tenant
    }
    pub fn request_id(&self) -> Uuid {
        self.request
    }
    pub fn revision(&self) -> i64 {
        self.revision
    }
    pub fn state(&self) -> NativePendingState {
        self.state
    }
}

#[derive(FromRow)]
struct Row {
    identity_hash: String,
    identity_hex: String,
    request_id: String,
    binding: String,
    profile: String,
    revision: i64,
    stage: i64,
}

impl Row {
    fn validate(self, store: &str) -> laravel::Result<NativePending> {
        let tenant = decode(&self.identity_hex)?;
        let request = self
            .request_id
            .parse::<Uuid>()
            .map_err(|_| RegistryError::CorruptRecord)?;
        if key(&tenant) != self.identity_hash
            || request.is_nil()
            || request.to_string() != self.request_id
            || self.binding.bytes().all(|byte| byte == b'0')
            || self.binding.len() != 64
            || !self
                .binding
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(RegistryError::CorruptRecord.into());
        }
        let state = match (self.stage, self.revision) {
            (0, 1) => NativePendingState::Reserved,
            (1, 2) => NativePendingState::Cancelled,
            (2, 2) => NativePendingState::Preparing,
            (3, 3) => NativePendingState::Ready,
            (4, 4) => NativePendingState::Personalizing,
            (5, 5) => NativePendingState::Published,
            (6, 3 | 5) => NativePendingState::Failed,
            (7, 4 | 6) => NativePendingState::Cleaning,
            (8, 5 | 7) => NativePendingState::Cleaned,
            _ => return Err(RegistryError::CorruptRecord.into()),
        };
        Ok(NativePending {
            store: store.to_owned(),
            tenant,
            request,
            binding: self.binding,
            metadata: TenantMetadata::parse(&self.profile)
                .map_err(|_| RegistryError::CorruptRecord)?,
            revision: self.revision,
            state,
        })
    }
}

#[derive(FromRow)]
struct MaintenanceRow {
    identity_hash: String,
    enabled: i64,
}

impl NativeRegistry {
    fn require_fleet(&self) -> laravel::Result<()> {
        if self.version < FLEET_VERSION {
            return Err(RegistryError::InvalidStore.into());
        }
        Ok(())
    }

    pub(super) async fn pending_by_id(
        &self,
        tx: &mut Transaction<'_>,
        id: &TenantId,
    ) -> laravel::Result<Option<NativePending>> {
        let rows = tx.query(match tx.driver() {
            Driver::Postgres => "SELECT identity_hash,identity_hex,request_id,binding,profile,revision,stage FROM tenancy_native_pending WHERE identity_hash=$1",
            _ => "SELECT identity_hash,identity_hex,request_id,binding,profile,revision,stage FROM tenancy_native_pending WHERE identity_hash=?",
        }).bind(key(id)).select_as::<Row>().await?;
        if rows.len() > 1 {
            return Err(RegistryError::CorruptRecord.into());
        }
        let row = rows
            .into_iter()
            .next()
            .map(|row| row.validate(&self.store))
            .transpose()?;
        if row.as_ref().is_some_and(|row| row.tenant_id() != id) {
            return Err(RegistryError::CorruptRecord.into());
        }
        Ok(row)
    }

    /// Reserve an identity without publishing an active tenant. The
    /// binding is a digest of the trusted provisioner's immutable, nonsecret
    /// placement/strategy contract, not a credential. Replays require exact
    /// equality; cancellation keeps the reserved identity tombstoned.
    pub async fn reserve_pending(
        &self,
        id: &TenantId,
        request: Uuid,
        binding: [u8; 32],
        metadata: &TenantMetadata,
    ) -> laravel::Result<NativePending> {
        let attempt = self
            .authority
            .attempt(Action::DatabaseProvision, Some(id), None);
        attempt.finish(
            self.try_reserve_pending(id, request, binding, metadata)
                .await,
        )
    }

    async fn try_reserve_pending(
        &self,
        id: &TenantId,
        request: Uuid,
        binding: [u8; 32],
        metadata: &TenantMetadata,
    ) -> laravel::Result<NativePending> {
        self.require_fleet()?;
        if request.is_nil() || binding == [0; 32] {
            return Err(RegistryError::InvalidGenerator.into());
        }
        let binding = hex(&binding);
        self.transact(true, async |tx| {
            if let Some(row) = self.pending_by_id(tx, id).await? {
                if self.read(tx, id).await?.is_some() != (row.state == NativePendingState::Published) {
                    return Err(RegistryError::CorruptRecord.into());
                }
                if row.store == self.store && row.request == request && row.binding == binding && row.metadata == *metadata {
                    return Ok(row);
                }
                return Err(RegistryError::DuplicateIdentity.into());
            }
            if self.read(tx, id).await?.is_some() { return Err(RegistryError::DuplicateIdentity.into()); }
            let occupied = tx.query(match tx.driver() {
                Driver::Postgres => "SELECT COUNT(*) FROM tenancy_native_pending WHERE request_id=$1",
                _ => "SELECT COUNT(*) FROM tenancy_native_pending WHERE request_id=?",
            }).bind(request.to_string()).scalar::<i64>().await?;
            if occupied != Some(0) { return Err(RegistryError::DuplicateIdentity.into()); }
            tx.query(match tx.driver() {
                Driver::Postgres => "INSERT INTO tenancy_native_pending(identity_hash,identity_hex,request_id,binding,profile,revision,stage) VALUES($1,$2,$3,$4,$5,1,0)",
                _ => "INSERT INTO tenancy_native_pending(identity_hash,identity_hex,request_id,binding,profile,revision,stage) VALUES(?,?,?,?,?,1,0)",
            }).bind(key(id)).bind(hex(&id.canonical_bytes())).bind(request.to_string()).bind(binding.as_str()).bind(metadata.encode()?).statement().await?;
            let row = self.pending_by_id(tx, id).await?.ok_or(RegistryError::CorruptRecord)?;
            if row.request != request || row.binding != binding || row.metadata != *metadata || row.revision != 1 || row.state != NativePendingState::Reserved {
                return Err(RegistryError::CorruptRecord.into());
            }
            Ok(row)
        }).await
    }

    /// List allocation history including published and tombstoned rows in canonical
    /// order. Requires matching central authority, never tenant scope.
    pub async fn pending_tenants(&self) -> laravel::Result<Vec<NativePending>> {
        self.require_fleet()?;
        self.transact(false, async |tx| {
            let mut rows = tx.query("SELECT identity_hash,identity_hex,request_id,binding,profile,revision,stage FROM tenancy_native_pending")
                .select_as::<Row>().await?.into_iter().map(|row| row.validate(&self.store)).collect::<laravel::Result<Vec<_>>>()?;
            rows.sort_by_cached_key(|row| row.tenant_id().canonical_bytes());
            Ok(rows)
        }).await
    }

    /// Cancel only an exact reservation. Does not delete a physical
    /// allocation or permit reuse of its identity.
    pub async fn cancel_pending(&self, expected: &NativePending) -> laravel::Result<NativePending> {
        let attempt =
            self.authority
                .attempt(Action::DatabaseProvision, Some(expected.tenant_id()), None);
        attempt.finish(self.try_cancel_pending(expected).await)
    }

    async fn try_cancel_pending(&self, expected: &NativePending) -> laravel::Result<NativePending> {
        self.require_fleet()?;
        if expected.state != NativePendingState::Reserved {
            return Err(RegistryError::StaleRevision.into());
        }
        self.advance_pending(expected, NativePendingState::Cancelled, None)
            .await
    }

    /// Offline V5 only. Verify external work has stopped. For Cleaning,
    /// independently confirm the bound allocation is already absent.
    /// Failed allocations still require the normal binding-checked prune.
    pub async fn reconcile_pending(
        &self,
        expected: &NativePending,
        review: crate::persistent_registry::Reconciliation,
    ) -> laravel::Result<NativePending> {
        use NativePendingState::*;
        let attempt = self
            .authority
            .attempt(Action::Reconcile, Some(expected.tenant_id()), None);
        attempt.finish(async {
            let _exclusive = self.lock_stopped_workers()?;
            if review.operator <= 0 || review.evidence <= 0 {
                return Err(RegistryError::InvalidReview.into());
            }
            let next = match expected.state {
                Preparing | Personalizing => Failed,
                Cleaning => Cleaned,
                _ => return Err(RegistryError::StaleRevision.into()),
            };
            if self.allocation(expected.tenant_id()).await? != *expected {
                return Err(RegistryError::StaleRevision.into());
            }
            self.protection.record_review(serde_json::json!({
                "store": self.store, "request": expected.request.to_string(), "revision": expected.revision,
                "stage": expected.state as i64, "binding": expected.binding,
                "operator": review.operator, "evidence": review.evidence
            }))?;
            self.advance_pending(expected,next,None).await
        }.await)
    }

    pub(crate) async fn allocation(&self, id: &TenantId) -> laravel::Result<NativePending> {
        self.admission_verifier()?;
        self.transact(false, async |tx| {
            self.pending_by_id(tx, id)
                .await?
                .ok_or_else(|| RegistryError::StaleRevision.into())
        })
        .await
    }

    pub(crate) async fn advance_pending(
        &self,
        expected: &NativePending,
        state: NativePendingState,
        profile: Option<&TenantMetadata>,
    ) -> laravel::Result<NativePending> {
        self.transition_pending(expected, state, profile, None)
            .await
    }

    pub(crate) async fn begin_pending_claim(
        &self,
        expected: &NativePending,
        profile: &TenantMetadata,
        migration: Option<DatabaseChange<'_>>,
    ) -> laravel::Result<NativePending> {
        self.transition_pending(
            expected,
            NativePendingState::Personalizing,
            Some(profile),
            migration,
        )
        .await
    }

    async fn transition_pending(
        &self,
        expected: &NativePending,
        state: NativePendingState,
        profile: Option<&TenantMetadata>,
        migration: Option<DatabaseChange<'_>>,
    ) -> laravel::Result<NativePending> {
        use NativePendingState::*;
        if state != Cancelled {
            self.admission_verifier()?;
        }
        if !matches!(
            (expected.state, state),
            (Reserved, Cancelled | Preparing)
                | (Preparing, Ready | Failed)
                | (Ready, Personalizing | Cleaning)
                | (Personalizing, Published | Failed)
                | (Failed, Cleaning)
                | (Cleaning, Cleaned)
        ) || profile.is_some() != (state == Personalizing)
        {
            return Err(RegistryError::StaleRevision.into());
        }
        if expected.store != self.store {
            return Err(RegistryError::ForeignStore.into());
        }
        let id = expected.tenant_id();
        let version = expected.revision();
        let actual = self.transact(true, async |tx| {
            let row = self.pending_by_id(tx, expected.tenant_id()).await?.ok_or(RegistryError::StaleRevision)?;
            if &row != expected || self.read(tx,row.tenant_id()).await?.is_some() { return Err(RegistryError::StaleRevision.into()); }
            let metadata = profile.unwrap_or(&row.metadata);
            let next = row.revision.checked_add(1).ok_or(RegistryError::RevisionExhausted)?;
            match state {
                Preparing => {
                    proposal(CreatingPendingTenant { tenant: id.clone(), version }).await?;
                    DatabaseChange::allocation(id, next, DatabaseOperation::Create).before().await?;
                }
                Personalizing => {
                    proposal(PullingPendingTenant { tenant: id.clone(), version }).await?;
                    // Veto the checked claim before committing its reservation or
                    // touching storage. Interrupted physical work stays fenced.
                    lifecycle::creating(id).await?;
                    if let Some(migration) = migration {
                        migration.before().await?;
                    }
                }
                Cleaning => DatabaseChange::allocation(id, next, DatabaseOperation::Delete).before().await?,
                _ => {}
            }
            let updated = tx.query(match tx.driver() {
                Driver::Postgres => "UPDATE tenancy_native_pending SET revision=$1,stage=$2,profile=$3 WHERE identity_hash=$4 AND revision=$5 AND stage=$6",
                _ => "UPDATE tenancy_native_pending SET revision=?,stage=?,profile=? WHERE identity_hash=? AND revision=? AND stage=?",
            }).bind(next).bind(state as i64).bind(metadata.encode()?).bind(key(row.tenant_id())).bind(row.revision).bind(row.state as i64).update().await?;
            if updated != 1 { return Err(RegistryError::StaleRevision.into()); }
            if state == Published {
                self.insert_tenant(tx,row.tenant_id(),metadata).await?;
            }
            let mut expected = row;
            expected.revision = next;
            expected.state = state;
            if let Some(profile) = profile { expected.metadata = profile.clone(); }
            let actual = self.pending_by_id(tx, expected.tenant_id()).await?.ok_or(RegistryError::CorruptRecord)?;
            if actual != expected { return Err(RegistryError::CorruptRecord.into()); }
            Ok(actual)
        }).await?;
        // The external journal and the SQL transition are both confirmed here.
        let tenant = id.clone();
        let version = actual.revision();
        match state {
            Ready => {
                DatabaseChange::allocation(id, expected.revision(), DatabaseOperation::Create)
                    .confirmed(&())
                    .await;
                dispatch_committed(PendingTenantCreated { tenant, version }).await;
            }
            Published => {
                lifecycle::created(tenant.clone()).await;
                dispatch_committed(PendingTenantPulled { tenant, version }).await;
            }
            _ => {}
        }
        Ok(actual)
    }

    pub(super) async fn maintenance_enabled(
        &self,
        tx: &mut Transaction<'_>,
        id: &TenantId,
    ) -> laravel::Result<bool> {
        let rows = tx.query(match tx.driver() {
            Driver::Postgres => "SELECT identity_hash,enabled FROM tenancy_native_maintenance WHERE identity_hash=$1",
            _ => "SELECT identity_hash,enabled FROM tenancy_native_maintenance WHERE identity_hash=?",
        }).bind(key(id)).select_as::<MaintenanceRow>().await?;
        match rows.as_slice() {
            [] => Ok(false),
            [row] if row.identity_hash == key(id) && row.enabled == 1 => Ok(true),
            _ => Err(RegistryError::CorruptRecord.into()),
        }
    }

    pub(super) async fn clear_maintenance(
        &self,
        tx: &mut Transaction<'_>,
        id: &TenantId,
    ) -> laravel::Result<()> {
        tx.query(match tx.driver() {
            Driver::Postgres => "DELETE FROM tenancy_native_maintenance WHERE identity_hash=$1",
            _ => "DELETE FROM tenancy_native_maintenance WHERE identity_hash=?",
        })
        .bind(key(id))
        .delete()
        .await?;
        Ok(())
    }

    pub async fn in_maintenance(&self, id: &TenantId) -> laravel::Result<bool> {
        self.require_fleet()?;
        self.transact(false, async |tx| self.maintenance_enabled(tx, id).await)
            .await
    }

    /// Maintenance transitions invalidate prior revisions. No bypass is
    /// available on this staging backend; never silently accept one.
    pub async fn set_maintenance(
        &self,
        expected: &RegistryRevision,
        on: bool,
    ) -> laravel::Result<RegistryRecord> {
        let attempt = self.authority.attempt(
            Action::DatabaseMaintenance,
            Some(expected.tenant_id()),
            None,
        );
        let record = attempt.finish(self.try_set_maintenance(expected, on).await)?;
        crate::persistent_registry::fleet::maintenance_changed(expected, &record, on).await;
        Ok(record)
    }

    async fn try_set_maintenance(
        &self,
        expected: &RegistryRevision,
        on: bool,
    ) -> laravel::Result<RegistryRecord> {
        self.require_fleet()?;
        self.check_revision(expected)?;
        self.transact(true, async |tx| {
            let row = self.current(tx, expected).await?;
            if self.maintenance_enabled(tx, expected.tenant_id()).await? == on {
                return Ok(row);
            }
            let changed = self.change(tx, expected, None, false).await?;
            if on {
                tx.query(match tx.driver() {
                    Driver::Postgres => {
                        "INSERT INTO tenancy_native_maintenance(identity_hash,enabled) VALUES($1,1)"
                    }
                    _ => {
                        "INSERT INTO tenancy_native_maintenance(identity_hash,enabled) VALUES(?,1)"
                    }
                })
                .bind(key(expected.tenant_id()))
                .statement()
                .await?;
            } else {
                self.clear_maintenance(tx, expected.tenant_id()).await?;
            }
            if self.maintenance_enabled(tx, expected.tenant_id()).await? != on {
                return Err(RegistryError::CorruptRecord.into());
            }
            Ok(changed)
        })
        .await
    }
}

#[cfg(all(test, feature = "sqlite"))]
#[path = "fleet_tests.rs"]
mod tests;
