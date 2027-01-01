//! Native offline receipt quarantine. The physical adapter must be trusted
//! and verify its own target. Acknowledgement is not independent effect
//! evidence; uncertain receipts are never released by a clock or guessed
//! rollback. No distributed worker-reconciliation capability is exposed.

use super::{NativeRegistry, RECEIPT_VERSION, decode, hex, key};
use crate::{
    TenantId,
    audit::Action,
    persistent_registry::{
        DatabaseEvent, DatabaseEventError, DatabaseOperation, DatabaseOutcome, Recorded,
        RegistryError, RegistryRecord, RegistryRevision, ReviewedOutcome,
    },
    scope::within_central,
};
use laravel::{
    db::{Driver, FromRow, Transaction},
    str::Uuid,
};

pub(super) async fn verify_schema(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    use laravel::db::schema::ReferentialAction::{NoAction, Restrict};
    let indexes = tx.schema().indexes("tenancy_native_receipts").await?;
    let keys = tx.schema().foreign_keys("tenancy_native_receipts").await?;
    if !indexes
        .iter()
        .any(|index| !index.unique && index.columns == ["identity_hash", "outcome"])
        || keys.len() != 1
        || !matches!(keys[0].on_delete, NoAction | Restrict)
        || !matches!(keys[0].on_update, NoAction | Restrict)
        || keys[0].columns != ["identity_hash"]
        || keys[0].foreign_table != "tenants"
        || keys[0].foreign_columns != ["identity_hash"]
    {
        return Err(RegistryError::InvalidStore.into());
    }
    let valid = match tx.driver() {
        Driver::Sqlite => {
            tx.query("SELECT COUNT(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name='tenancy_native_receipts'").scalar::<i64>().await? == Some(0)
            && tx.query("SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name='tenancy_native_receipts' AND lower(sql) NOT LIKE '%check%' AND lower(sql) NOT LIKE '%collate%' AND lower(sql) NOT LIKE '%generated%' AND lower(sql) NOT LIKE '%conflict%'").scalar::<i64>().await? == Some(1)
        }
        Driver::Postgres => tx.query("SELECT count(*) FROM pg_catalog.pg_class c
            WHERE c.relnamespace='public'::regnamespace AND c.relname='tenancy_native_receipts'
            AND c.relkind='r' AND NOT c.relispartition AND NOT c.relrowsecurity AND c.relowner=current_user::regrole
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_trigger WHERE tgrelid=c.oid AND NOT tgisinternal)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_constraint WHERE conrelid=c.oid AND (contype='c' OR NOT convalidated OR condeferrable))
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid=c.oid AND attgenerated<>'')
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_inherits WHERE inhrelid=c.oid OR inhparent=c.oid)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_rewrite WHERE ev_class=c.oid)").scalar::<i64>().await? == Some(1),
        Driver::MySql | Driver::MariaDb => {
            crate::provider::central::require_trigger_visibility(tx).await?;
            tx.query("SELECT COUNT(*) FROM information_schema.tables t WHERE t.table_schema = DATABASE()
                AND t.table_name='tenancy_native_receipts' AND t.engine='InnoDB' AND t.table_type='BASE TABLE' AND @@foreign_key_checks=1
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

#[derive(FromRow)]
struct Row {
    operation_id: String,
    identity_hash: String,
    identity_hex: String,
    revision: i64,
    operation: i64,
    outcome: i64,
    evidence: i64,
}

impl Row {
    fn validate(self, version: i64) -> laravel::Result<DatabaseEvent> {
        use DatabaseEventError::CorruptEvent;
        let tenant = decode(&self.identity_hex)?;
        let id = self
            .operation_id
            .parse::<Uuid>()
            .map_err(|_| CorruptEvent)?;
        if id.is_nil()
            || (version < super::ADMISSION_VERSION && self.evidence != 0)
            || id.to_string() != self.operation_id
            || key(&tenant) != self.identity_hash
            || self.revision <= 0
        {
            return Err(CorruptEvent.into());
        }
        let operation = match self.operation {
            0 => DatabaseOperation::Create,
            1 => DatabaseOperation::Migrate,
            2 => DatabaseOperation::Seed,
            3 => DatabaseOperation::Rollback,
            4 => DatabaseOperation::Fresh,
            5 => DatabaseOperation::Delete,
            6 => DatabaseOperation::CompactHistory,
            _ => return Err(CorruptEvent.into()),
        };
        let outcome = match self.outcome {
            0 if self.evidence == 0 => DatabaseOutcome::Pending,
            1 => DatabaseOutcome::Succeeded,
            2 if self.evidence == 0 => DatabaseOutcome::Unconfirmed,
            3 if self.evidence > 0 => DatabaseOutcome::ReviewedNoEffect,
            _ => return Err(CorruptEvent.into()),
        };
        Ok(DatabaseEvent {
            operation_id: id,
            tenant,
            revision: self.revision,
            operation,
            outcome,
            review_evidence: match self.evidence {
                0 => None,
                value => Some(value.try_into().map_err(|_| CorruptEvent)?),
            },
        })
    }
}

fn unresolved(event: &DatabaseEvent) -> bool {
    matches!(
        event.outcome,
        DatabaseOutcome::Pending | DatabaseOutcome::Unconfirmed
    )
}

async fn by_operation(
    tx: &mut Transaction<'_>,
    id: Uuid,
    version: i64,
) -> laravel::Result<Option<DatabaseEvent>> {
    let rows = tx.query(match tx.driver() {
        Driver::Postgres => "SELECT operation_id,identity_hash,identity_hex,revision,operation,outcome,evidence FROM tenancy_native_receipts WHERE operation_id=$1",
        _ => "SELECT operation_id,identity_hash,identity_hex,revision,operation,outcome,evidence FROM tenancy_native_receipts WHERE operation_id=?",
    }).bind(id.to_string()).select_as::<Row>().await?;
    if rows.len() > 1 {
        return Err(DatabaseEventError::CorruptEvent.into());
    }
    let event = rows
        .into_iter()
        .next()
        .map(|row| row.validate(version))
        .transpose()?;
    if event.as_ref().is_some_and(|event| event.operation_id != id) {
        return Err(DatabaseEventError::CorruptEvent.into());
    }
    Ok(event)
}

fn validate_history(event: &DatabaseEvent, current: &RegistryRecord) -> laravel::Result<()> {
    let revision = current.revision().number();
    let deletion = event.operation == DatabaseOperation::Delete;
    if &event.tenant != current.tenant_id()
        || event.revision > revision
        || (event.revision < revision && (deletion || unresolved(event)))
        || (event.revision == revision && current.is_active() == deletion)
    {
        return Err(DatabaseEventError::CorruptEvent.into());
    }
    Ok(())
}

async fn for_tenant(
    tx: &mut Transaction<'_>,
    current: &RegistryRecord,
    version: i64,
) -> laravel::Result<Vec<DatabaseEvent>> {
    let id = current.tenant_id();
    let rows = tx.query(match tx.driver() {
        Driver::Postgres => "SELECT operation_id,identity_hash,identity_hex,revision,operation,outcome,evidence FROM tenancy_native_receipts WHERE identity_hash=$1 ORDER BY operation_id",
        _ => "SELECT operation_id,identity_hash,identity_hex,revision,operation,outcome,evidence FROM tenancy_native_receipts WHERE identity_hash=? ORDER BY operation_id",
    }).bind(key(id)).select_as::<Row>().await?;
    let events = rows
        .into_iter()
        .map(|row| row.validate(version))
        .collect::<laravel::Result<Vec<_>>>()?;
    for event in &events {
        validate_history(event, current)?;
    }
    Ok(events)
}

impl NativeRegistry {
    /// Offline V5 only. Independently inspect the physical target and retain
    /// the evidence externally. A no-effect decision consumes the original ID.
    pub async fn review_database_event(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
        outcome: ReviewedOutcome,
        evidence: std::num::NonZeroU32,
    ) -> laravel::Result<()> {
        let attempt = self
            .authority
            .attempt(Action::Reconcile, Some(expected.tenant_id()), None);
        attempt.finish(async {
            self.check_revision(expected)?;
            let _exclusive = self.lock_stopped_workers()?;
            self.transact(true, async |tx| {
                let row = self.read(tx,expected.tenant_id()).await?.ok_or(RegistryError::StaleRevision)?;
                if row.revision()!=expected { return Err(RegistryError::StaleRevision.into()); }
                self.require_drained(tx, expected).await?;
                let mut event = by_operation(tx,id,self.version).await?.ok_or(DatabaseEventError::MissingEvent)?;
                validate_history(&event,&row)?;
                if !unresolved(&event) { return Err(DatabaseEventError::ReusedId.into()); }
                event.outcome = match outcome {
                    ReviewedOutcome::Applied => DatabaseOutcome::Succeeded,
                    ReviewedOutcome::NoEffect => DatabaseOutcome::ReviewedNoEffect,
                };
                event.review_evidence = Some(evidence.get());
                let changed = tx.query(match tx.driver() {
                    Driver::Postgres => "UPDATE tenancy_native_receipts SET outcome=$1,evidence=$2 WHERE operation_id=$3 AND outcome IN (0,2)",
                    _ => "UPDATE tenancy_native_receipts SET outcome=?,evidence=? WHERE operation_id=? AND outcome IN (0,2)",
                }).bind(event.outcome as i64).bind(i64::from(evidence.get())).bind(id.to_string()).update().await?;
                if changed != 1 || by_operation(tx,id,self.version).await? != Some(event) {
                    return Err(DatabaseEventError::CorruptEvent.into());
                }
                Ok(())
            }).await
        }.await)
    }

    fn require_receipts(&self) -> laravel::Result<()> {
        if self.version < RECEIPT_VERSION {
            return Err(RegistryError::InvalidStore.into());
        }
        Ok(())
    }

    pub(super) async fn require_no_unresolved_receipt(
        &self,
        tx: &mut Transaction<'_>,
        current: &RegistryRecord,
    ) -> laravel::Result<()> {
        self.require_receipts()?;
        if for_tenant(tx, current, self.version)
            .await?
            .iter()
            .any(unresolved)
        {
            return Err(DatabaseEventError::PendingReview.into());
        }
        Ok(())
    }

    /// Centrally authorized evidence inspection, including retained
    /// uncertain operations after a restart. Ordering is by operation ID,
    /// not an inferred chronology. No recovery release is exposed.
    pub async fn database_events(&self, id: &TenantId) -> laravel::Result<Vec<DatabaseEvent>> {
        self.require_receipts()?;
        self.transact(false, async |tx| match self.read(tx, id).await? {
            Some(row) => for_tenant(tx, &row, self.version).await,
            None => Ok(Vec::new()),
        })
        .await
    }

    /// Experimental receipt boundary for a trusted application-owned
    /// effect adapter. This does not provision a database, verify its
    /// physical ownership, or authorize native runtime activation. Trusted
    /// policy must supply a lazy effect that checks its immutable target
    /// before mutation. Success records only the adapter's acknowledgement.
    /// Never use with an unmanaged resource or a legacy authoritative store.
    /// Receipt/lease exclusion is atomic on the native central marker.
    /// Pending/uncertain receipts remain quarantined with no automatic retry.
    pub async fn record_trusted_database_operation<T>(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
        operation: DatabaseOperation,
        effect: impl Future<Output = laravel::Result<T>>,
    ) -> laravel::Result<Recorded<T>> {
        self.record_attempt(expected, id, operation, effect, false)
            .await
    }

    // The public generic receipt API accepts arbitrary application values.
    // Only a typed adapter has evidence of which physical change occurred.
    pub(crate) async fn record_effect<T: crate::database::events::Effect>(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
        operation: DatabaseOperation,
        effect: impl Future<Output = laravel::Result<T>>,
    ) -> laravel::Result<Recorded<T>> {
        let result = self
            .record_attempt(expected, id, operation, effect, true)
            .await;
        if let Ok(Recorded::Completed(value)) = &result {
            crate::database::events::DatabaseChange::registered(expected, Some(id), operation)
                .confirmed(value)
                .await;
        }
        result
    }

    async fn record_attempt<T>(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
        operation: DatabaseOperation,
        effect: impl Future<Output = laravel::Result<T>>,
        notify: bool,
    ) -> laravel::Result<Recorded<T>> {
        let action = match operation {
            DatabaseOperation::Create => Action::DatabaseProvision,
            DatabaseOperation::Delete => Action::DatabaseDelete,
            _ => Action::DatabaseMaintenance,
        };
        let attempt = self
            .authority
            .attempt(action, Some(expected.tenant_id()), None);
        attempt.finish(
            self.try_record(expected, id, operation, effect, notify)
                .await,
        )
    }

    async fn try_record<T>(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
        operation: DatabaseOperation,
        effect: impl Future<Output = laravel::Result<T>>,
        notify: bool,
    ) -> laravel::Result<Recorded<T>> {
        self.require_receipts()?;
        self.check_revision(expected)?;
        if self.version == super::ADMISSION_VERSION {
            self.register_worker()?;
        }
        if id.is_nil() {
            return Err(DatabaseEventError::InvalidId.into());
        }
        let replay = self.transact(true,async |tx| {
            let row = self.read(tx,expected.tenant_id()).await?.ok_or(RegistryError::StaleRevision)?;
            if let Some(event) = by_operation(tx,id,self.version).await? {
                if &event.tenant != expected.tenant_id() || event.revision != expected.number() || event.operation != operation {
                    return Err(DatabaseEventError::ReusedId.into());
                }
                validate_history(&event, &row)?;
                if event.outcome == DatabaseOutcome::ReviewedNoEffect {
                    return Err(DatabaseEventError::ReusedId.into());
                }
                return if event.outcome == DatabaseOutcome::Succeeded { Ok(true) } else { Err(DatabaseEventError::PendingReview.into()) };
            }
            if row.revision()!=expected || row.is_active() == (operation==DatabaseOperation::Delete) {
                return Err(RegistryError::StaleRevision.into());
            }
            self.require_drained(tx,expected).await?;
            self.require_no_unresolved_receipt(tx,&row).await?;
            if notify {
                crate::database::events::DatabaseChange::registered(expected, Some(id), operation).before().await?;
            }
            tx.query(match tx.driver() {
                Driver::Postgres => "INSERT INTO tenancy_native_receipts(operation_id,identity_hash,identity_hex,revision,operation,outcome,evidence) VALUES($1,$2,$3,$4,$5,0,0)",
                _ => "INSERT INTO tenancy_native_receipts(operation_id,identity_hash,identity_hex,revision,operation,outcome,evidence) VALUES(?,?,?,?,?,0,0)",
            }).bind(id.to_string()).bind(key(expected.tenant_id())).bind(hex(&expected.tenant_id().canonical_bytes())).bind(expected.number()).bind(operation as i64).statement().await?;
            let event = by_operation(tx,id,self.version).await?.ok_or(DatabaseEventError::MissingEvent)?;
            if &event.tenant != expected.tenant_id() || event.revision != expected.number() || event.operation != operation || event.outcome != DatabaseOutcome::Pending {
                return Err(DatabaseEventError::CorruptEvent.into());
            }
            Ok(false)
        }).await?;
        if replay {
            return Ok(Recorded::AlreadyCompleted);
        }

        // Only poll the external effect after durable reservation commits.
        // If the future is cancelled or fails scope revalidation, leave the
        // pending receipt untouched. Never infer outcome from a timeout.
        let result = within_central(&self.authority, effect).await?;
        let outcome = if result.is_ok() {
            DatabaseOutcome::Succeeded
        } else {
            DatabaseOutcome::Unconfirmed
        };
        self.transact(true,async |tx| {
            let event = by_operation(tx,id,self.version).await?.ok_or(DatabaseEventError::MissingEvent)?;
            if &event.tenant != expected.tenant_id() || event.revision != expected.number() || event.operation != operation || event.outcome != DatabaseOutcome::Pending {
                return Err(DatabaseEventError::CorruptEvent.into());
            }
            let row = self.read(tx,expected.tenant_id()).await?.ok_or(RegistryError::StaleRevision)?;
            if row.revision()!=expected { return Err(RegistryError::StaleRevision.into()); }
            let updated = tx.query(match tx.driver() {
                Driver::Postgres => "UPDATE tenancy_native_receipts SET outcome=$1 WHERE operation_id=$2 AND outcome=0",
                _ => "UPDATE tenancy_native_receipts SET outcome=? WHERE operation_id=? AND outcome=0",
            }).bind(outcome as i64).bind(id.to_string()).update().await?;
            if updated != 1 || by_operation(tx,id,self.version).await?.is_none_or(|row| row.outcome != outcome) {
                return Err(DatabaseEventError::CorruptEvent.into());
            }
            Ok(())
        }).await?;
        result.map(Recorded::Completed)
    }
}

#[cfg(all(test, feature = "sqlite"))]
#[path = "receipt_tests.rs"]
mod tests;
