//! Opt-in durable receipts for offline database changes.

use super::*;
use laravel::str::Uuid;
#[cfg(feature = "sqlite")]
use std::num::NonZeroU32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i64)]
pub enum DatabaseOperation {
    Create = 0,
    Migrate = 1,
    Seed = 2,
    Rollback = 3,
    Fresh = 4,
    Delete = 5,
    CompactHistory = 6,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i64)]
pub enum DatabaseOutcome {
    Pending = 0,
    Succeeded = 1,
    Unconfirmed = 2,
    ReviewedNoEffect = 3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReviewedOutcome {
    Applied,
    NoEffect,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DatabaseEvent {
    pub operation_id: Uuid,
    pub tenant: TenantId,
    pub revision: i64,
    pub operation: DatabaseOperation,
    pub outcome: DatabaseOutcome,
    pub review_evidence: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Recorded<T> {
    Completed(T),
    AlreadyCompleted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DatabaseEventError {
    InvalidId,
    ReusedId,
    PendingReview,
    MissingEvent,
    CorruptEvent,
}

impl std::error::Error for DatabaseEventError {}

impl std::fmt::Display for DatabaseEventError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidId => "an explicit database operation ID is required",
            Self::ReusedId => "database operation ID belongs to a different transition",
            Self::PendingReview => "database operation requires reconciliation",
            Self::MissingEvent => "database operation event is missing",
            Self::CorruptEvent => "invalid database event record",
        })
    }
}

#[cfg(feature = "sqlite")]
#[derive(laravel::db::FromRow)]
struct StoredEvent {
    operation_id: String,
    identity: Vec<u8>,
    revision: i64,
    operation: i64,
    outcome: i64,
    evidence: Option<i64>,
}

#[cfg(feature = "sqlite")]
impl StoredEvent {
    fn validate(self) -> laravel::Result<DatabaseEvent> {
        use DatabaseEventError::CorruptEvent;

        let operation_id = Uuid::parse_str(&self.operation_id).map_err(|_| CorruptEvent)?;
        let tenant = TenantId::from_canonical_bytes(&self.identity).map_err(|_| CorruptEvent)?;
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
            0 => DatabaseOutcome::Pending,
            1 => DatabaseOutcome::Succeeded,
            2 => DatabaseOutcome::Unconfirmed,
            3 => DatabaseOutcome::ReviewedNoEffect,
            _ => return Err(CorruptEvent.into()),
        };
        let review_evidence = self
            .evidence
            .map(u32::try_from)
            .transpose()
            .map_err(|_| CorruptEvent)?;
        if self.revision < 1
            || operation_id.is_nil()
            || review_evidence == Some(0)
            || (outcome == DatabaseOutcome::ReviewedNoEffect && review_evidence.is_none())
        {
            return Err(CorruptEvent.into());
        }
        Ok(DatabaseEvent {
            operation_id,
            tenant,
            revision: self.revision,
            operation,
            outcome,
            review_evidence,
        })
    }
}

#[cfg(feature = "sqlite")]
impl SqliteRegistry {
    /// Explicitly install the offline database receipt table on an existing
    /// registry. Run this from bound central scope before recorded operations.
    pub async fn install_database_events(&self) -> laravel::Result<()> {
        self.transact(async |tx| {
            tx.query(
                "CREATE TABLE IF NOT EXISTS tenancy_database_events (
                operation_id TEXT PRIMARY KEY NOT NULL,
                identity BLOB NOT NULL,
                revision INTEGER NOT NULL,
                operation INTEGER NOT NULL,
                outcome INTEGER NOT NULL,
                evidence INTEGER
            )",
            )
            .statement()
            .await?;
            tx.query(
                "CREATE UNIQUE INDEX IF NOT EXISTS tenancy_database_events_unresolved
                ON tenancy_database_events (identity) WHERE outcome IN (0, 2)",
            )
            .statement()
            .await?;
            Ok(())
        })
        .await
    }

    /// Read the durable receipts for one tenant from explicitly authorized
    /// central scope. Pending and unconfirmed both require physical review.
    pub async fn database_events(&self, tenant: &TenantId) -> laravel::Result<Vec<DatabaseEvent>> {
        self.transact(async |tx| {
            tx.query(
                "SELECT operation_id, identity, revision, operation, outcome, evidence
                FROM tenancy_database_events WHERE identity = ? ORDER BY rowid",
            )
            .bind(tenant.canonical_bytes())
            .select_as::<StoredEvent>()
            .await?
            .into_iter()
            .map(StoredEvent::validate)
            .collect()
        })
        .await
    }

    /// Resolve a pending receipt after stopping workers and independently
    /// inspecting all effects against external incident evidence. The caller
    /// authorizes the operator and retains that evidence.
    pub async fn review_database_event(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
        outcome: ReviewedOutcome,
        evidence: NonZeroU32,
    ) -> laravel::Result<()> {
        self.authority.require_central()?;
        let _exclusive = self.lock_stopped_workers()?;
        self.verify_store_revision(expected)?;
        self.transact(async |tx| {
            let current = self.read_record(tx, expected.tenant_id()).await?.ok_or(RegistryError::StaleRevision)?;
            if current.revision() != expected {
                return Err(RegistryError::StaleRevision.into());
            }
            let outstanding = tx.query("SELECT COUNT(*) FROM tenancy_registry_leases WHERE identity = ?")
                .bind(expected.tenant_id().canonical_bytes()).scalar::<i64>().await?;
            if outstanding != Some(0) {
                return Err(RegistryError::DrainPending.into());
            }
            let event = read_event(tx, id).await?.ok_or(DatabaseEventError::MissingEvent)?;
            if &event.tenant != expected.tenant_id() || event.revision > expected.number() {
                return Err(DatabaseEventError::ReusedId.into());
            }
            if !matches!(event.outcome, DatabaseOutcome::Pending | DatabaseOutcome::Unconfirmed) {
                return Err(DatabaseEventError::ReusedId.into());
            }
            let outcome = match outcome {
                ReviewedOutcome::Applied => DatabaseOutcome::Succeeded,
                ReviewedOutcome::NoEffect => DatabaseOutcome::ReviewedNoEffect,
            };
            tx.query("UPDATE tenancy_database_events SET outcome = ?, evidence = ? WHERE operation_id = ?")
                .bind(outcome as i64).bind(i64::from(evidence.get())).bind(id.to_string())
                .statement().await?;
            Ok(())
        }).await
    }

    pub(crate) async fn record_database_operation<T>(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
        operation: DatabaseOperation,
        effect: impl Future<Output = laravel::Result<T>>,
    ) -> laravel::Result<Recorded<T>> {
        let action = match operation {
            DatabaseOperation::Create => crate::audit::Action::DatabaseProvision,
            DatabaseOperation::Delete => crate::audit::Action::DatabaseDelete,
            _ => crate::audit::Action::DatabaseMaintenance,
        };
        let attempt = self
            .authority
            .attempt(action, Some(expected.tenant_id()), None);
        attempt.finish(
            self.try_record_database_operation(expected, id, operation, effect)
                .await,
        )
    }

    async fn try_record_database_operation<T>(
        &self,
        expected: &RegistryRevision,
        id: Uuid,
        operation: DatabaseOperation,
        effect: impl Future<Output = laravel::Result<T>>,
    ) -> laravel::Result<Recorded<T>> {
        self.authority.require_central()?;
        self.verify_store_revision(expected)?;
        let _exclusive = self.lock_stopped_workers()?;
        if id.is_nil() {
            return Err(DatabaseEventError::InvalidId.into());
        }
        let replay = self.transact(async |tx| {
            if let Some(event) = read_event(tx, id).await? {
                if &event.tenant != expected.tenant_id() || event.revision != expected.number() || event.operation != operation {
                    return Err(DatabaseEventError::ReusedId.into());
                }
                return match event.outcome {
                    DatabaseOutcome::Succeeded => Ok(true),
                    DatabaseOutcome::ReviewedNoEffect => Err(DatabaseEventError::ReusedId.into()),
                    _ => Err(DatabaseEventError::PendingReview.into()),
                };
            }
            let record = self.read_record(tx, expected.tenant_id()).await?.ok_or(RegistryError::StaleRevision)?;
            if record.revision() != expected || record.is_active() == (operation == DatabaseOperation::Delete) {
                return Err(RegistryError::StaleRevision.into());
            }
            let owner = expected.tenant_id().canonical_bytes();
            let unresolved = tx.query("SELECT COUNT(*) FROM tenancy_database_events WHERE identity = ? AND outcome IN (0, 2)")
                .bind(owner.as_slice()).scalar::<i64>().await?;
            if unresolved != Some(0) {
                return Err(DatabaseEventError::PendingReview.into());
            }
            tx.query("INSERT INTO tenancy_database_events (operation_id, identity, revision, operation, outcome)
                VALUES (?, ?, ?, ?, ?)")
                .bind(id.to_string()).bind(owner.as_slice()).bind(expected.number())
                .bind(operation as i64).bind(DatabaseOutcome::Pending as i64).statement().await?;
            Ok(false)
        }).await?;
        if replay {
            return Ok(Recorded::AlreadyCompleted);
        }
        let result = effect.await;
        let outcome = if result.is_ok() {
            DatabaseOutcome::Succeeded
        } else {
            DatabaseOutcome::Unconfirmed
        };
        self.transact(async |tx| {
            let updated = tx.query("UPDATE tenancy_database_events SET outcome = ? WHERE operation_id = ? AND outcome = 0")
                .bind(outcome as i64).bind(id.to_string()).update().await?;
            if updated != 1 {
                return Err(DatabaseEventError::CorruptEvent.into());
            }
            Ok(())
        }).await?;
        result.map(Recorded::Completed)
    }
}

#[cfg(feature = "sqlite")]
pub(crate) async fn reserve_offline_receipt(
    tx: &mut Transaction<'_>,
    expected: &RegistryRevision,
    operation: DatabaseOperation,
) -> laravel::Result<Uuid> {
    let id = Uuid::parse_str(&generation::new_registry_id()?)?;
    tx.query(
        "INSERT INTO tenancy_database_events (operation_id, identity, revision, operation, outcome)
        VALUES (?, ?, ?, ?, ?)",
    )
    .bind(id.to_string())
    .bind(expected.tenant_id().canonical_bytes())
    .bind(expected.number())
    .bind(operation as i64)
    .bind(DatabaseOutcome::Pending as i64)
    .statement()
    .await?;
    Ok(id)
}

#[cfg(feature = "sqlite")]
pub(crate) async fn lock_offline_receipt(
    tx: &mut Transaction<'_>,
    id: Uuid,
) -> laravel::Result<()> {
    let count = tx
        .query(
            "UPDATE tenancy_database_events SET outcome=outcome WHERE operation_id=? AND outcome=0",
        )
        .bind(id.to_string())
        .update()
        .await?;
    if count != 1 {
        return Err(DatabaseEventError::CorruptEvent.into());
    }
    Ok(())
}

/// A missing outcome means the work was skipped or native rollback was acknowledged.
#[cfg(feature = "sqlite")]
pub(crate) async fn settle_offline_receipt(
    tx: &mut Transaction<'_>,
    id: Uuid,
    outcome: Option<DatabaseOutcome>,
) -> laravel::Result<()> {
    let count = match outcome {
        Some(outcome) => {
            tx.query(
                "UPDATE tenancy_database_events SET outcome=? WHERE operation_id=? AND outcome=0",
            )
            .bind(outcome as i64)
            .bind(id.to_string())
            .update()
            .await?
        }
        None => {
            tx.query("DELETE FROM tenancy_database_events WHERE operation_id=? AND outcome=0")
                .bind(id.to_string())
                .delete()
                .await?
        }
    };
    if count != 1 {
        return Err(DatabaseEventError::CorruptEvent.into());
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
async fn read_event(tx: &mut Transaction<'_>, id: Uuid) -> laravel::Result<Option<DatabaseEvent>> {
    tx.query(
        "SELECT operation_id, identity, revision, operation, outcome, evidence
        FROM tenancy_database_events WHERE operation_id = ?",
    )
    .bind(id.to_string())
    .select_one_as::<StoredEvent>()
    .await?
    .map(StoredEvent::validate)
    .transpose()
}

#[cfg(feature = "sqlite")]
pub(super) async fn require_no_pending_database_event(
    tx: &mut Transaction<'_>,
    tenant: &TenantId,
    except: Option<Uuid>,
) -> laravel::Result<()> {
    if tx.schema().has_table("tenancy_database_events").await? {
        let unresolved = tx.query("SELECT COUNT(*) FROM tenancy_database_events WHERE identity = ? AND outcome IN (0, 2) AND operation_id <> ?")
            .bind(tenant.canonical_bytes()).bind(except.map_or_else(String::new, |id| id.to_string())).scalar::<i64>().await?;
        if unresolved != Some(0) {
            return Err(DatabaseEventError::PendingReview.into());
        }
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Authority, run_central};

    #[tokio::test]
    async fn cancelled_database_change_keeps_one_receipt_until_offline_review()
    -> laravel::Result<()> {
        let dir = tempfile::tempdir()?;
        let issuer = Authority::new();
        let tenant = "cancelled-operation".parse::<TenantId>()?;
        let path = dir.path().join("central.sqlite");
        let (registry, record, reopened) = run_central(issuer.grant_central()?, async {
            let registry = SqliteRegistry::create_sqlite(&issuer.verifier(), &path).await?;
            registry.install_database_events().await?;
            let record = registry.create(&tenant, &TenantMetadata::default()).await?;
            let reopened = SqliteRegistry::open_sqlite(&issuer.verifier(), &path).await?;
            Ok::<_, laravel::Error>((registry, record, reopened))
        })
        .await??;
        let id = Uuid::from_u128(1);
        let (started, observed) = tokio::sync::oneshot::channel();
        let mut change = Box::pin(run_central(
            issuer.grant_central()?,
            registry.record_database_operation(
                record.revision(),
                id,
                DatabaseOperation::Create,
                async {
                    started.send(()).unwrap();
                    std::future::pending::<laravel::Result<()>>().await
                },
            ),
        ));
        let check = run_central(issuer.grant_central()?, async {
            observed.await?;
            let events = reopened.database_events(&tenant).await?;
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].outcome, DatabaseOutcome::Pending);
            assert_eq!(
                reopened
                    .review_database_event(
                        record.revision(),
                        id,
                        ReviewedOutcome::NoEffect,
                        1.try_into()?
                    )
                    .await
                    .unwrap_err()
                    .downcast_ref(),
                Some(&RegistryError::DrainPending)
            );
            Ok::<_, laravel::Error>(())
        });
        tokio::select! {
            result = change.as_mut() => panic!("unfinished change returned: {result:?}"),
            result = check => result??,
        }
        drop(change);

        run_central(issuer.grant_central()?, async {
            let events = reopened.database_events(&tenant).await?;
            assert_eq!(events[0].outcome, DatabaseOutcome::Pending);
            let blocked = reopened
                .record_database_operation(
                    record.revision(),
                    Uuid::from_u128(2),
                    DatabaseOperation::Create,
                    async { Ok::<_, laravel::Error>(()) },
                )
                .await
                .unwrap_err();
            assert_eq!(
                blocked.downcast_ref(),
                Some(&DatabaseEventError::PendingReview)
            );
            reopened
                .review_database_event(
                    record.revision(),
                    id,
                    ReviewedOutcome::NoEffect,
                    1.try_into()?,
                )
                .await?;
            let events = reopened.database_events(&tenant).await?;
            assert_eq!(events[0].outcome, DatabaseOutcome::ReviewedNoEffect);
            Ok::<_, laravel::Error>(())
        })
        .await??;
        Ok(())
    }
}
