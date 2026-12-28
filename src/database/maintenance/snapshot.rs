//! SQLite schema-only export. Never execute SQL supplied by a dump.
//! Replay the trusted manifest and compare its resulting catalog in-transaction.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    engine: String,
    migrations: Vec<String>,
    definitions: Vec<String>,
}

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
        tx.query("INSERT INTO tenancy_lab_maintenance(owner,kind,name,position) VALUES(?,0,?,?)")
            .bind(row.owner.clone())
            .bind(row.name.clone())
            .bind(row.position)
            .statement()
            .await?;
    }
    Ok(())
}

impl TenantDatabases {
    async fn offline_schema<T>(
        &self,
        id: &TenantId,
        work: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        let (fence, config) = self.sqlite_maintenance_target(id)?;
        let registry = &fence.registry;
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
        self.offline_schema(id, async |tx| {
            let empty = snapshot(tx, steps).await?;
            if tx.schema().has_table(LEDGER).await?
                || !empty.definitions.is_empty()
                || empty.engine != expected.engine
                || empty.migrations != expected.migrations
            {
                return Err(ScopeError::Conflict.into());
            }
            plan.run_steps(tx, &id.canonical_bytes()).await?;
            if snapshot(tx, steps).await? != expected {
                return Err(ScopeError::Conflict.into());
            }
            Ok(())
        })
        .await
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
        let (fence, _) = self.sqlite_maintenance_target(&ids[0])?;
        let mut required: Vec<_> = fence
            .registry
            .list()
            .await?
            .into_iter()
            .filter(|row| row.is_active())
            .map(|row| row.tenant_id().clone())
            .collect();
        required.sort_by_cached_key(TenantId::canonical_bytes);
        if ids != required {
            return Err(ScopeError::Conflict.into());
        }
        for id in &ids {
            if self.dump_sqlite(id, steps).await? != dump {
                return Err(ScopeError::Conflict.into());
            }
        }
        let plan = Plan::new(steps, &[], Operation::Migrate, Mode::Preview)?;
        for id in &ids {
            self.offline_schema(id, async |tx| {
                let owner = id.canonical_bytes();
                let current = snapshot(tx, steps).await?;
                if !plan.run_steps(tx, &owner).await?.changes.is_empty()
                    || serde_json::to_vec(&current)? != dump
                {
                    return Err(ScopeError::Conflict.into());
                }
                tx.query("DELETE FROM tenancy_lab_maintenance")
                    .delete()
                    .await?;
                tx.query(
                    "INSERT INTO tenancy_lab_maintenance(owner,kind,name,position) VALUES(?,2,?,?)",
                )
                .bind(owner)
                .bind(serde_json::to_string(&current.migrations)?)
                .bind(i64::try_from(steps.len())?)
                .statement()
                .await?;
                Ok(())
            })
            .await?;
        }
        Ok(())
    }
}
