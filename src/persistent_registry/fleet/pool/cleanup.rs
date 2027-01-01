use super::*;
use crate::events::{
    CreatingStorageSymlink, RemovingStorageSymlink, StorageSymlinkCreated, StorageSymlinkRemoved,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Purge {
    Preview,
    Confirm,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PendingState {
    Preparing,
    Ready,
    Failed,
    Queued,
    Claiming,
    Retry,
    Purging,
    Blocked,
}
impl PendingState {
    fn parse(stage: &str) -> Result<Self> {
        Ok(match stage {
            "preparing" => Self::Preparing,
            "ready" => Self::Ready,
            "failed" => Self::Failed,
            "queued" => Self::Queued,
            "claiming" => Self::Claiming,
            "retry" => Self::Retry,
            "purging" => Self::Purging,
            "blocked" => Self::Blocked,
            _ => return Err(invalid()),
        })
    }
}
#[derive(Debug, Clone)]
pub struct Pending {
    pub id: TenantId,
    pub state: PendingState,
    pub created_ms: i64,
    pub changed_ms: i64,
    pub version: i64,
    pub assigned: bool,
}

impl<P: Provisioner> Pool<P> {
    /// Inclusive creation cutoff in Unix milliseconds.
    pub async fn pending(
        &self,
        state: Option<PendingState>,
        through_ms: i64,
    ) -> Result<Vec<Pending>> {
        if through_ms < 0 {
            return Err(invalid());
        }
        self.registry.transact(async |tx|{
            let rows=tx.query("SELECT identity,stage,version,profile,domain,request_id,fingerprint,created,changed,link
                FROM tenancy_slots WHERE pool=? AND created<=? AND stage NOT IN ('active','retired','purged')
                AND NOT EXISTS (SELECT 1 FROM tenancy_registry WHERE identity=tenancy_slots.identity)
                ORDER BY created,identity").bind(&self.config.name).bind(through_ms).select_as::<Slot>().await?;
            let mut output=Vec::new();
            for row in rows{
                let stage=PendingState::parse(&row.stage)?;
                if state.is_none_or(|s|s==stage){
                    output.push(Pending{id:row.id()?,state:stage,created_ms:row.created,changed_ms:row.changed,
                        version:row.version,assigned:row.request_id.is_some()});
                }
            }
            Ok(output)
        }).await
    }

    pub async fn pending_count(
        &self,
        state: Option<PendingState>,
        through_ms: i64,
    ) -> Result<usize> {
        Ok(self.pending(state, through_ms).await?.len())
    }

    /// Discovery only. Revalidate the selected identities before offline DDL.
    pub async fn migration_targets(&self, include_pending: bool) -> Result<Vec<TenantId>> {
        self.registry
            .transact(async |tx| {
                #[derive(db::FromRow)]
                struct Target {
                    identity: Vec<u8>,
                }
                tx.query(
                    "SELECT identity FROM tenancy_slots WHERE pool=? AND
                (stage='active' OR (?=1 AND stage='ready' AND created>?)) ORDER BY identity",
                )
                .bind(&self.config.name)
                .bind(i64::from(include_pending))
                .bind(self.cutoff()?)
                .select_as::<Target>()
                .await?
                .into_iter()
                .map(|r| Ok(TenantId::from_canonical_bytes(&r.identity)?))
                .collect()
            })
            .await
    }

    pub async fn retry_prepare(&self, id: &TenantId) -> Result<()> {
        let _guard = self.registry.lock_provisioning()?;
        let row = self
            .registry
            .transact(async |tx| {
                let row = slot(tx, &self.config.name, id).await?;
                if row.stage != "failed"
                    || row.request_id.is_some()
                    || !self.capacity(tx).await?
                    || self.available(tx).await? >= self.config.target
                {
                    return Err(stale());
                }
                transition(tx, &row, "preparing", EventKind::Preparing).await?;
                slot(tx, &self.config.name, id).await
            })
            .await?;
        self.finish(row).await?;
        Ok(())
    }

    pub async fn allocation_version(&self, id: &TenantId) -> Result<i64> {
        self.registry
            .transact(async |tx| Ok(slot(tx, &self.config.name, id).await?.version))
            .await
    }

    /// Only after the operator stops all workers and reconciles external effects.
    pub async fn recover_interrupted(
        &self,
        id: &TenantId,
        version: i64,
        evidence: i64,
    ) -> Result<()> {
        if evidence <= 0 {
            return Err(RegistryError::InvalidReview.into());
        }
        let _guard = self.registry.lock_stopped_workers()?;
        self.registry
            .transact(async |tx| {
                let row = slot(tx, &self.config.name, id).await?;
                if row.version != version {
                    return Err(stale());
                }
                let next = match row.stage.as_str() {
                    "preparing" | "claiming" if row.request_id.is_some() => "retry",
                    "preparing" => "failed",
                    "purging" => "blocked",
                    _ => return Err(stale()),
                };
                transition(tx, &row, next, EventKind::Recovered).await?;
                tx.query("UPDATE tenancy_slots SET evidence=? WHERE identity=?")
                    .bind(evidence)
                    .bind(&row.identity)
                    .statement()
                    .await?;
                Ok(())
            })
            .await
    }

    pub async fn set_link(&self, id: &TenantId, on: bool) -> Result<()> {
        let _guard = self.registry.lock_provisioning()?;
        self.registry
            .transact(async |tx| {
                let row = slot(tx, &self.config.name, id).await?;
                if !matches!(row.stage.as_str(), "ready" | "active") {
                    return Err(stale());
                }
                self.prepare_link(tx, &row, id, on).await
            })
            .await?;
        self.registry
            .transact(async |tx| {
                let row = slot(tx, &self.config.name, id).await?;
                if !matches!(row.stage.as_str(), "ready" | "active") {
                    return Err(stale());
                }
                self.apply_link(tx, &row, id, on).await
            })
            .await?
    }

    async fn prepare_link(
        &self,
        tx: &mut Transaction<'_>,
        row: &Slot,
        id: &TenantId,
        on: bool,
    ) -> Result<()> {
        let previous = tx
            .query("SELECT enabled FROM tenancy_link_intents WHERE identity=?")
            .bind(&row.identity)
            .scalar::<i64>()
            .await?;
        tx.query(
            "INSERT INTO tenancy_link_intents(identity,enabled) VALUES(?,?)
            ON CONFLICT(identity) DO UPDATE SET enabled=excluded.enabled",
        )
        .bind(&row.identity)
        .bind(i64::from(on))
        .statement()
        .await?;
        // Reconcile a previous filesystem operation whose journal write failed
        // before applying or superseding its intent.
        let present = self.disk.link_present(id)?;
        self.record_link(tx, row, present, previous == Some(i64::from(present)))
            .await
    }

    async fn apply_link(
        &self,
        tx: &mut Transaction<'_>,
        row: &Slot,
        id: &TenantId,
        on: bool,
    ) -> Result<Result<()>> {
        // Take the registry write lock before touching the filesystem. A
        // rollback restores the intent for reconciliation on the next call.
        let matched = tx
            .query("DELETE FROM tenancy_link_intents WHERE identity=? AND enabled=?")
            .bind(&row.identity)
            .bind(i64::from(on))
            .delete()
            .await?;
        if matched != 1 {
            let other = tx
                .query("SELECT enabled FROM tenancy_link_intents WHERE identity=?")
                .bind(&row.identity)
                .scalar::<i64>()
                .await?;
            return if other.is_none() && row.link == i64::from(on) {
                Ok(Ok(()))
            } else {
                Err(stale())
            };
        }
        let changed = self.disk.link_present(id)? != on;
        if changed {
            let tenant = id.clone();
            let version = row.version;
            let proposal = if on {
                self.disk.check_slot(id)?;
                lifecycle::proposal(CreatingStorageSymlink { tenant, version }).await
            } else {
                let removing = RemovingStorageSymlink { tenant, version };
                if row.stage == "purging" {
                    // Mandatory cleanup has already been authorized and reserved.
                    // Report listener failures without interrupting the purge.
                    lifecycle::dispatch_committed(removing).await;
                    Ok(())
                } else {
                    lifecycle::proposal(removing).await
                }
            };
            // Commit removal of a rejected intent. Only interrupted physical
            // work should leave an intent for later reconciliation.
            if let Err(error) = proposal {
                return Ok(Err(error));
            }
            self.registry.verifier().require_central()?;
        }
        self.disk.set_link(id, on)?;
        self.record_link(tx, row, on, changed).await?;
        Ok(Ok(()))
    }

    async fn record_link(
        &self,
        tx: &mut Transaction<'_>,
        row: &Slot,
        on: bool,
        confirmed: bool,
    ) -> Result<()> {
        if row.link == i64::from(on) {
            return Ok(());
        }
        tx.query("UPDATE tenancy_slots SET link=? WHERE identity=?")
            .bind(i64::from(on))
            .bind(&row.identity)
            .statement()
            .await?;
        let event = if on {
            EventKind::Linked
        } else {
            EventKind::Unlinked
        };
        let tenant = row.id()?;
        let version = if row.stage == "purging" {
            emit(tx, &tenant, event).await?;
            row.version
        } else {
            transition(tx, row, &row.stage, event).await?;
            row.version
                .checked_add(1)
                .ok_or(RegistryError::RevisionExhausted)?
        };
        if !confirmed {
            return Ok(());
        }
        tx.after_commit(move || async move {
            if on {
                lifecycle::dispatch_committed(StorageSymlinkCreated { tenant, version }).await;
            } else {
                lifecycle::dispatch_committed(StorageSymlinkRemoved { tenant, version }).await;
            }
            Ok(())
        })
        .await
    }

    /// Only unassigned resources can be selected for age-based removal.
    pub async fn prune(&self, through_ms: i64, mode: Purge) -> Result<Vec<TenantId>> {
        let mut selected = Vec::new();
        for item in self.pending(None, through_ms).await? {
            if item.assigned
                || !matches!(
                    item.state,
                    PendingState::Ready | PendingState::Failed | PendingState::Blocked
                )
            {
                continue;
            }
            if mode == Purge::Confirm {
                let _guard = self.registry.lock_provisioning()?;
                let row = self
                    .registry
                    .transact(async |tx| {
                        let row = slot(tx, &self.config.name, &item.id).await?;
                        if row.version != item.version
                            || row.request_id.is_some()
                            || row.created > through_ms
                            || !matches!(row.stage.as_str(), "ready" | "failed" | "blocked")
                        {
                            return Err(stale());
                        }
                        DatabaseChange::allocation(
                            &item.id,
                            row.version,
                            DatabaseOperation::Delete,
                        )
                        .before()
                        .await?;
                        transition(tx, &row, "purging", EventKind::Purging).await?;
                        slot(tx, &self.config.name, &item.id).await
                    })
                    .await?;
                let outcome = self.destroy(row).await?;
                drop(_guard);
                DatabaseChange::allocation(&item.id, item.version, DatabaseOperation::Delete)
                    .confirmed(&outcome)
                    .await;
            }
            selected.push(item.id);
        }
        Ok(selected)
    }

    /// Retire through SqliteRegistry::retire first. Close all catalogs and
    /// stop database users before separately confirming physical cleanup.
    pub async fn purge_retired(&self, expected: &RegistryRevision, mode: Purge) -> Result<()> {
        let _guard = (mode == Purge::Confirm)
            .then(|| self.registry.lock_stopped_workers())
            .transpose()?;
        self.registry.verify_store_revision(expected)?;
        let id = expected.tenant_id();
        let row = self
            .registry
            .transact(async |tx| {
                let record = self.registry.read_record(tx, id).await?.ok_or_else(stale)?;
                if record.is_active() || record.revision() != expected {
                    return Err(stale());
                }
                let row = slot(tx, &self.config.name, id).await?;
                if row.stage == "purged" {
                    return Ok(None);
                }
                if !matches!(row.stage.as_str(), "retired" | "blocked") {
                    return Err(stale());
                }
                crate::persistent_registry::database_events::require_no_pending_database_event(
                    tx, id, None,
                )
                .await?;
                if tx
                    .query("SELECT COUNT(*) FROM tenancy_registry_leases WHERE identity=?")
                    .bind(&row.identity)
                    .scalar::<i64>()
                    .await?
                    != Some(0)
                {
                    return Err(RegistryError::DrainPending.into());
                }
                if mode == Purge::Preview {
                    return Ok(None);
                }
                DatabaseChange::registered(expected, None, DatabaseOperation::Delete)
                    .before()
                    .await?;
                transition(tx, &row, "purging", EventKind::Purging).await?;
                Ok(Some(slot(tx, &self.config.name, id).await?))
            })
            .await?;
        if let Some(row) = row {
            let outcome = self.destroy(row).await?;
            drop(_guard);
            DatabaseChange::registered(expected, None, DatabaseOperation::Delete)
                .confirmed(&outcome)
                .await;
        }
        Ok(())
    }

    async fn destroy(&self, row: Slot) -> Result<RemovalOutcome> {
        let id = row.id()?;
        let outcome: Result<RemovalOutcome> = async {
            self.registry
                .transact(async |tx| self.prepare_link(tx, &row, &id, false).await)
                .await?;
            self.registry
                .transact(async |tx| {
                    let current = slot(tx, &self.config.name, &id).await?;
                    self.apply_link(tx, &current, &id, false).await
                })
                .await??;
            let removed = destroy_database(&self.backend, &id).await?;
            self.disk.delete_slot(&id)?;
            Ok(removed)
        }
        .await;
        self.registry.transact(async |tx|{
            let Ok(effect) = &outcome else {
                return transition(tx, &row, "blocked", EventKind::Failed).await;
            };
            // A vetoed reservation has no storage lifecycle to close. A
            // recovered purge can still finish an earlier StorageCreated.
            if effect.deleted || row.storage_created(tx).await? {
                emit(tx,&id,EventKind::StorageDeleted).await?;
            }
            transition(tx,&row,"purged",EventKind::Purged).await?;
            tx.query("UPDATE tenancy_slots SET external=NULL,domain=NULL,profile='{}',link=0 WHERE identity=?")
                .bind(&row.identity).statement().await?;
            Ok(())
        }).await?;
        outcome
    }
}
