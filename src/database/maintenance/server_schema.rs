//! Trusted migration replay only. A dump never supplies executable SQL.
use super::*;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

#[derive(Clone, Copy)]
pub(in crate::database) enum Task<'a> {
    Export(bool, &'a OnceLock<Vec<u8>>),
    Load(bool, &'a [u8]),
    Compact(bool, &'a [u8]),
}

impl Task<'_> {
    fn postgres(self) -> bool {
        match self {
            Self::Export(pg, _) | Self::Load(pg, _) | Self::Compact(pg, _) => pg,
        }
    }

    async fn version(self, tx: &mut Transaction<'_>) -> laravel::Result<String> {
        tx.query("SELECT version()")
            .scalar::<String>()
            .await?
            .ok_or_else(|| invalid("missing server version"))
    }

    async fn catalog(self, tx: &mut Transaction<'_>) -> laravel::Result<Vec<String>> {
        #[derive(laravel::db::FromRow)]
        struct Row {
            definition: String,
        }
        let sql = if self.postgres() {
            "SELECT json_build_array(table_schema,table_name,column_name,udt_name,character_maximum_length,numeric_precision,numeric_scale,is_nullable,column_default,is_identity,is_generated)::text AS definition
            FROM information_schema.columns WHERE table_schema NOT IN ('pg_catalog','information_schema') AND table_schema NOT LIKE 'pg_%' AND NOT (table_schema='public' AND table_name='tenancy_lab_maintenance')
            ORDER BY table_schema,table_name,ordinal_position"
        } else {
            "SELECT CAST(JSON_ARRAY(table_name,column_name,column_type,is_nullable,column_default,column_key,extra,collation_name) AS CHAR) AS definition
            FROM information_schema.columns WHERE table_schema=DATABASE() AND table_name NOT IN ('tenancy_lab_maintenance','tenancy_lab_allocation')
            ORDER BY table_name,ordinal_position"
        };
        Ok(tx
            .query(sql)
            .select_as::<Row>()
            .await?
            .into_iter()
            .map(|r| r.definition)
            .collect())
    }

    pub(super) async fn preflight(
        self,
        tx: &mut Transaction<'_>,
        plan: &Plan<'_>,
    ) -> laravel::Result<()> {
        if plan.migrations.is_empty() {
            return Err(ScopeError::Conflict.into());
        }
        let existing = tx.schema().has_table(LEDGER).await?;
        if existing
            && tx
                .query("SELECT COUNT(*) FROM tenancy_lab_maintenance WHERE kind NOT IN (0,2)")
                .scalar::<i64>()
                .await?
                != Some(0)
        {
            return Err(ScopeError::Conflict.into());
        }
        if let Self::Load(_, dump) = self {
            if dump.len() <= 32 || dump.len() > 8 * 1024 * 1024 {
                return Err(ScopeError::Conflict.into());
            }
            let (checksum, body) = dump.split_at(32);
            if &Sha256::digest(body)[..] != checksum {
                return Err(ScopeError::Conflict.into());
            }
            let (pg, version, names, columns): (bool, String, Vec<String>, Vec<String>) =
                serde_json::from_slice(body)?;
            if pg != self.postgres()
                || version != self.version(tx).await?
                || columns.is_empty()
                || !names
                    .iter()
                    .map(String::as_str)
                    .eq(plan.migrations.iter().map(|m| m.name))
                || !self.catalog(tx).await?.is_empty()
                || (existing
                    && tx
                        .query("SELECT COUNT(*) FROM tenancy_lab_maintenance")
                        .scalar::<i64>()
                        .await?
                        != Some(0))
            {
                return Err(ScopeError::Conflict.into());
            }
        }
        Ok(())
    }

    pub(super) async fn verify(
        self,
        tx: &mut Transaction<'_>,
        plan: &Plan<'_>,
        report: &Report,
    ) -> laravel::Result<()> {
        if matches!(self, Self::Load(..)) && !report.applied {
            return Ok(());
        }
        let columns = self.catalog(tx).await?;
        if columns.is_empty() {
            return Err(ScopeError::Conflict.into());
        }
        let names: Vec<_> = plan.migrations.iter().map(|m| m.name).collect();
        let body =
            serde_json::to_vec(&(self.postgres(), self.version(tx).await?, &names, columns))?;
        let mut bytes = Sha256::digest(&body).to_vec();
        bytes.extend(body);
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(ScopeError::Conflict.into());
        }
        match self {
            Self::Export(_, slot) if report.changes.is_empty() => {
                slot.set(bytes).map_err(|_| ScopeError::Conflict.into())
            }
            Self::Load(_, expected) if bytes == expected => Ok(()),
            Self::Compact(_, expected) if bytes == expected && report.changes.is_empty() => {
                let checkpoint = serde_json::to_string(&names)?;
                if checkpoint.len() > 255 {
                    return Err(ScopeError::Conflict.into());
                }
                if report.applied {
                    let owner = report.tenant.canonical_bytes();
                    let count = i64::try_from(names.len())?;
                    tx.query("DELETE FROM tenancy_lab_maintenance")
                        .delete()
                        .await?;
                    laravel::db::query!(tx,"INSERT INTO tenancy_lab_maintenance(owner,kind,name,position) VALUES({owner},2,{checkpoint},{count})").statement().await?;
                }
                Ok(())
            }
            _ => Err(ScopeError::Conflict.into()),
        }
    }
}

macro_rules! schema_api {
    ($pg:literal) => {
        /// Require an exact active fleet and a matching dump at every destination
        /// before confirming. Each destination commits its own reversible checkpoint.
        pub async fn compact_schema(&self,targets:&[RegistryRevision],steps:&[Migration],dump:&[u8],
            confirm:impl FnOnce(&[Report])->bool)->laravel::Result<()>{
            let registry=&self.registry;
            registry.verifier().require_central()?;
            let attempt=registry.verifier().attempt(crate::audit::Action::DatabaseMaintenance,None,None);
            let result=async {
                if targets.is_empty(){return Err(ScopeError::Conflict.into())}
                let mut revisions:Vec<_>=targets.iter().collect();
                revisions.sort_by_cached_key(|rev|rev.tenant_id().canonical_bytes());
                let ids:Vec<_>=revisions.iter().map(|r|r.tenant_id().clone()).collect();
                let mut plan=Plan::new(steps,&[],Operation::Migrate,Mode::Preview)?;
                plan.schema=Some(super::maintenance::server_schema::Task::Compact($pg,dump));
                let _guard=registry.lock_stopped_workers()?;
                registry.transact(async |tx|{
                    tx.query("UPDATE tenancy_registry_meta SET schema_version=schema_version WHERE singleton=1").statement().await?;
                    super::maintenance::snapshot::check_compaction_fleet(tx,&ids).await?;
                    let mut reports=Vec::new();
                    for revision in &revisions {
                        registry.check_drained(tx,revision,true,None).await?;
                        reports.push(self.maintain_admitted(revision,&plan).await?);
                    }
                    if !confirm(&reports){return Err(ScopeError::Conflict.into())}
                    plan.confirm_compaction();
                    for revision in revisions {
                        self.maintain_admitted(revision,&plan).await?;
                    }
                    Ok(())
                }).await
            }.await;
            attempt.finish(result)
        }

        /// Export the verified current unseeded migration manifest and column catalog.
        pub async fn dump_schema(&self,expected:&RegistryRevision,steps:&[Migration])->laravel::Result<Vec<u8>>{
            let slot=std::sync::OnceLock::new();
            self.schema_operation(expected,steps,Mode::Preview,super::maintenance::server_schema::Task::Export($pg,&slot)).await?;
            slot.into_inner().ok_or_else(||ScopeError::Conflict.into())
        }

        /// Preview or replay a trusted schema on an empty, owned allocation.
        pub async fn load_schema(&self,expected:&RegistryRevision,steps:&[Migration],dump:&[u8],mode:Mode)->laravel::Result<Report>{
            self.schema_operation(expected,steps,mode,super::maintenance::server_schema::Task::Load($pg,dump)).await
        }

        async fn schema_operation(&self,expected:&RegistryRevision,steps:&[Migration],mode:Mode,task:super::maintenance::server_schema::Task<'_>)->laravel::Result<Report>{
            let attempt=self.registry.verifier().attempt(crate::audit::Action::DatabaseMaintenance,Some(expected.tenant_id()),None);
            let result=async {
                self.registry.verifier().require_central()?;
                let mut plan=Plan::new(steps,&[],Operation::Migrate,mode)?;
                plan.schema=Some(task);
                let _guard=self.registry.lock_stopped_workers()?;
                self.registry.transact(async |tx|{
                    tx.query("UPDATE tenancy_registry_meta SET schema_version=schema_version WHERE singleton=1").statement().await?;
                    self.registry.check_drained(tx,expected,true,None).await?;
                    self.maintain_admitted(expected,&plan).await
                }).await
            }.await;
            attempt.finish(result)
        }
    };
}
pub(in crate::database) use schema_api;
