//! SQLite schema-only export. Never execute SQL supplied by a dump.
//! Replay the trusted manifest and compare its resulting catalog in-transaction.
use super::*;
#[cfg(feature = "sqlite")]
use serde::{Deserialize, Serialize};

#[cfg(feature = "sqlite")]
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    engine: String,
    migrations: Vec<String>,
    definitions: Vec<String>,
}

#[cfg(feature = "sqlite")]
async fn snapshot(tx: &mut Transaction<'_>, steps: &[Migration]) -> laravel::Result<Snapshot> {
    #[derive(laravel::db::FromRow)]
    struct Definition {
        sql: String,
    }
    let version = tx
        .query("SELECT sqlite_version()")
        .scalar::<String>()
        .await?
        .ok_or(ScopeError::Conflict)?;
    let definitions=tx.query("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT GLOB 'sqlite_*' AND tbl_name!='tenancy_lab_maintenance' ORDER BY type,name")
        .select_as::<Definition>().await?.into_iter().map(|d|d.sql).collect();
    Ok(Snapshot {
        engine: format!("sqlite-{version}"),
        migrations: steps.iter().map(|step| step.name.to_owned()).collect(),
        definitions,
    })
}

pub(super) fn expand(
    rows: &mut Vec<History>,
    owner: &[u8],
    steps: &[Migration],
) -> laravel::Result<()> {
    if owner.is_empty() || rows.len() != 1 || rows[0].owner != owner || rows[0].position <= 0 {
        return Err(ScopeError::Conflict.into());
    }
    let count = usize::try_from(rows[0].position)?;
    let names: Vec<String> = serde_json::from_str(&rows[0].name)?;
    if names.len() != count
        || count > steps.len()
        || !names.iter().zip(steps).all(|(a, b)| a == b.name)
    {
        return Err(ScopeError::Conflict.into());
    }
    *rows = names
        .into_iter()
        .enumerate()
        .map(|(i, name)| History {
            owner: owner.to_vec(),
            kind: 0,
            name,
            position: i as i64,
        })
        .collect();
    Ok(())
}

pub(super) async fn restore_rows(
    tx: &mut Transaction<'_>,
    rows: &[History],
) -> laravel::Result<()> {
    tx.query("DELETE FROM tenancy_lab_maintenance WHERE kind=2")
        .delete()
        .await?;
    for row in rows {
        let owner = &row.owner;
        let name = &row.name;
        let position = row.position;
        laravel::db::query!(tx,"INSERT INTO tenancy_lab_maintenance(owner,kind,name,position) VALUES({owner},0,{name},{position})").statement().await?;
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
pub(in crate::database) async fn check_compaction_fleet(
    tx: &mut Transaction<'_>,
    ids: &[TenantId],
) -> laravel::Result<()> {
    #[derive(laravel::db::FromRow)]
    struct Identity {
        identity: Vec<u8>,
    }
    let rows = tx
        .query("SELECT identity FROM tenancy_registry WHERE active=1 ORDER BY identity")
        .select_as::<Identity>()
        .await?;
    if rows.len() != ids.len()
        || rows
            .iter()
            .zip(ids)
            .any(|(row, id)| row.identity != id.canonical_bytes())
    {
        return Err(ScopeError::Conflict.into());
    }
    if tx.schema().has_table("tenancy_slots").await?
        && tx.query("SELECT 1 FROM tenancy_slots WHERE stage NOT IN ('active','retired','purged') LIMIT 1")
            .scalar::<i64>().await?.is_some()
    {
        return Err(ScopeError::Conflict.into());
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
async fn verify_compaction_snapshot(
    tx: &mut Transaction<'_>,
    id: &TenantId,
    plan: &Plan<'_>,
    dump: &[u8],
) -> laravel::Result<Snapshot> {
    let current = snapshot(tx, plan.migrations).await?;
    if !plan
        .run_steps(tx, &id.canonical_bytes())
        .await?
        .changes
        .is_empty()
        || serde_json::to_vec(&current)? != dump
    {
        return Err(ScopeError::Conflict.into());
    }
    Ok(current)
}

#[cfg(feature = "sqlite")]
impl TenantDatabases {
    async fn offline_schema<T>(
        &self,
        id: &TenantId,
        work: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        let (fence, config) = self.sqlite_maintenance_target(id)?;
        let registry = fence.registry.legacy()?;
        let _guard = registry.lock_stopped_workers()?;
        let db = self.manager.connect(config)?;
        let result = registry
            .while_drained(&fence.revision, true, None, async {
                db.transaction(async |tx| {
                    let output = work(tx).await?;
                    registry.verifier().require_central()?;
                    Ok(output)
                })
                .await
            })
            .await;
        db.close().await;
        result
    }

    pub async fn dump_sqlite(
        &self,
        id: &TenantId,
        steps: &[Migration],
    ) -> laravel::Result<Vec<u8>> {
        let check = Plan::new(steps, &[], Operation::Migrate, Mode::Preview)?;
        self.offline_schema(id, async |tx| {
            if steps.is_empty()
                || !check
                    .run_steps(tx, &id.canonical_bytes())
                    .await?
                    .changes
                    .is_empty()
            {
                return Err(ScopeError::Conflict.into());
            }
            Ok(serde_json::to_vec(&snapshot(tx, steps).await?)?)
        })
        .await
    }

    pub async fn load_sqlite(
        &self,
        id: &TenantId,
        steps: &[Migration],
        dump: &[u8],
    ) -> laravel::Result<()> {
        if steps.is_empty() || dump.len() > 4_194_304 {
            return Err(ScopeError::Conflict.into());
        }
        let expected: Snapshot = serde_json::from_slice(dump)?;
        let plan = Plan::new(steps, &[], Operation::Migrate, Mode::Apply)?;
        let (fence, config) = self.sqlite_maintenance_target(id)?;
        let registry = fence.registry.legacy()?;
        let _guard = registry.lock_stopped_workers()?;
        let db = self.manager.connect(config)?;
        let (receipt, result) = recorded_target(
            registry,
            &fence.revision,
            DatabaseOperation::Migrate,
            async || {
                observed_transaction(registry, &db, async |tx| {
                    let empty = snapshot(tx, steps).await?;
                    if tx.schema().has_table(LEDGER).await?
                        || !empty.definitions.is_empty()
                        || empty.engine != expected.engine
                        || empty.migrations != expected.migrations
                    {
                        return Err(ScopeError::Conflict.into());
                    }
                    let report = plan.run_steps(tx, &id.canonical_bytes()).await?;
                    if snapshot(tx, steps).await? != expected {
                        return Err(ScopeError::Conflict.into());
                    }
                    Ok(Report {
                        tenant: id.clone(),
                        applied: report.applied,
                        changes: report.changes,
                    })
                })
                .await
            },
        )
        .await?;
        drop(_guard);
        DatabaseChange::registered(&fence.revision, Some(receipt), DatabaseOperation::Migrate)
            .confirmed(&result?)
            .await;
        Ok(())
    }

    /// Authorize the complete catalog. Reject pending, missing, lagging or
    /// seeded histories. Keep a reversible checkpoint for rollback support.
    pub async fn compact_sqlite(
        &self,
        steps: &[Migration],
        dump: &[u8],
        approve: impl Fn(&[TenantId]) -> bool,
    ) -> laravel::Result<()> {
        let mut ids: Vec<_> = self.names.keys().cloned().collect();
        ids.sort_by_cached_key(TenantId::canonical_bytes);
        if ids.is_empty() || !approve(&ids) {
            return Err(ScopeError::Conflict.into());
        }
        if steps.is_empty() {
            return Err(ScopeError::Conflict.into());
        }
        let targets = ids
            .iter()
            .map(|id| self.sqlite_maintenance_target(id))
            .collect::<laravel::Result<Vec<_>>>()?;
        let registry = targets[0].0.registry.legacy()?;
        let _guard = registry.lock_stopped_workers()?;
        let plan = Plan::new(steps, &[], Operation::Migrate, Mode::Preview)?;
        registry
            .transact(async |tx| {
                check_compaction_fleet(tx, &ids).await?;
                for (fence, config) in &targets {
                    registry
                        .check_drained(tx, &fence.revision, true, None)
                        .await?;
                    let db = self.manager.connect(config.clone())?;
                    observed_transaction(registry, &db, async |tenant| {
                        verify_compaction_snapshot(tenant, fence.revision.tenant_id(), &plan, dump)
                            .await
                    })
                    .await??;
                }
                Ok(())
            })
            .await?;
        let revisions: Vec<_> = targets.iter().map(|(fence, _)| &fence.revision).collect();
        recorded_fleet(registry, &revisions, DatabaseOperation::CompactHistory, false, async |central, receipts| {
            let mut error = check_compaction_fleet(central, &ids).await.err();
            for ((fence, config), receipt) in targets.iter().zip(receipts) {
                if error.is_some() {
                    settle_offline_receipt(central, *receipt, None).await?;
                    continue;
                }
                let result = match self.manager.connect(config.clone()) {
                    Ok(db) => observed_transaction(registry, &db, async |tx| {
                        let id = fence.revision.tenant_id();
                        let current = verify_compaction_snapshot(tx, id, &plan, dump).await?;
                        tx.query("DELETE FROM tenancy_lab_maintenance").delete().await?;
                        tx.query("INSERT INTO tenancy_lab_maintenance(owner,kind,name,position) VALUES(?,2,?,?)")
                            .bind(id.canonical_bytes())
                            .bind(serde_json::to_string(&current.migrations)?)
                            .bind(i64::try_from(steps.len())?)
                            .statement().await?;
                        Ok(())
                    }).await,
                    Err(error) => Ok(Err(error)),
                };
                record_transaction_result(central, *receipt, &result).await?;
                error = result.and_then(|result| result).err();
            }
            Ok(error.map_or(Ok(()), Err))
        }).await?
    }
}
