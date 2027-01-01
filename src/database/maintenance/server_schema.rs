//! Trusted migration replay only. A dump never supplies executable SQL.
use super::*;
use laravel::db::AssertSqlSafe;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

const DUMP_FORMAT: u8 = 1;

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
        if self.postgres() {
            return postgres_catalog(tx).await;
        }
        let unsupported = tx.query("SELECT EXISTS(
            SELECT 1 FROM information_schema.tables WHERE table_schema=DATABASE() AND table_type<>'BASE TABLE'
            UNION ALL SELECT 1 FROM information_schema.routines WHERE routine_schema=DATABASE()
            UNION ALL SELECT 1 FROM information_schema.triggers WHERE trigger_schema=DATABASE()
            UNION ALL SELECT 1 FROM information_schema.events WHERE event_schema=DATABASE()
        )").scalar::<i64>().await?;
        if unsupported != Some(0) {
            return Err(ScopeError::Conflict.into());
        }
        let names = tx.query("SELECT table_name FROM information_schema.tables
            WHERE table_schema=DATABASE() AND table_name NOT IN ('tenancy_lab_maintenance','tenancy_lab_allocation')
            ORDER BY BINARY table_name").select().await?;
        let mut definitions = Vec::with_capacity(names.len());
        for name in names {
            let table: String = name.try_get(0)?;
            if !table
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                return Err(ScopeError::Conflict.into());
            }
            let row = tx
                .query(AssertSqlSafe(format!("SHOW CREATE TABLE `{table}`")))
                .select_one()
                .await?
                .ok_or(ScopeError::Conflict)?;
            definitions.push(row.try_get(1)?);
        }
        Ok(definitions)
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
            let (format, pg, version, names, definitions): (
                u8,
                bool,
                String,
                Vec<String>,
                Vec<String>,
            ) = serde_json::from_slice(body)?;
            if format != DUMP_FORMAT
                || pg != self.postgres()
                || version != self.version(tx).await?
                || definitions.is_empty()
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
        let definitions = self.catalog(tx).await?;
        if definitions.is_empty() {
            return Err(ScopeError::Conflict.into());
        }
        let names: Vec<_> = plan.migrations.iter().map(|m| m.name).collect();
        let body = serde_json::to_vec(&(
            DUMP_FORMAT,
            self.postgres(),
            self.version(tx).await?,
            &names,
            definitions,
        ))?;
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

async fn postgres_catalog(tx: &mut Transaction<'_>) -> laravel::Result<Vec<String>> {
    // Fingerprint supported definitions. Fail closed on other application
    // objects so an empty column catalog cannot authorize a restore.
    let unsupported = tx.query("SELECT EXISTS(
        SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
            WHERE n.nspname NOT LIKE 'pg_%' AND n.nspname<>'information_schema'
              AND (c.relkind NOT IN ('r','i','S') OR c.relrowsecurity OR c.relispartition)
        UNION ALL SELECT 1 FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
            WHERE n.nspname NOT LIKE 'pg_%' AND n.nspname<>'information_schema'
        UNION ALL SELECT 1 FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace
            WHERE n.nspname NOT LIKE 'pg_%' AND n.nspname<>'information_schema' AND t.typtype IN ('d','e','r','m')
        UNION ALL SELECT 1 FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid
            JOIN pg_namespace n ON n.oid=c.relnamespace
            WHERE n.nspname NOT LIKE 'pg_%' AND n.nspname<>'information_schema' AND NOT t.tgisinternal
        UNION ALL SELECT 1 FROM pg_event_trigger
    )").scalar::<bool>().await?;
    if unsupported != Some(false) {
        return Err(ScopeError::Conflict.into());
    }
    let rows = tx.query("WITH app AS (
        SELECT c.oid, n.nspname, c.relname, c.relkind, c.relpersistence
        FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE n.nspname NOT LIKE 'pg_%' AND n.nspname<>'information_schema'
          AND NOT (n.nspname='public' AND c.relname='tenancy_lab_maintenance')
    )
    SELECT definition FROM (
        SELECT json_build_array('schema',nspname)::text AS definition FROM pg_namespace
            WHERE nspname NOT LIKE 'pg_%' AND nspname NOT IN ('information_schema','public')
        UNION ALL SELECT json_build_array('table',nspname,relname,relpersistence)::text FROM app WHERE relkind='r'
        UNION ALL SELECT json_build_array('column',app.nspname,app.relname,a.attnum,a.attname,
            format_type(a.atttypid,a.atttypmod),a.attnotnull,a.attidentity,a.attgenerated,
            col.collname,pg_get_expr(d.adbin,d.adrelid))::text
            FROM app JOIN pg_attribute a ON a.attrelid=app.oid
            LEFT JOIN pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum
            LEFT JOIN pg_collation col ON col.oid=a.attcollation
            WHERE app.relkind='r' AND a.attnum>0 AND NOT a.attisdropped
        UNION ALL SELECT json_build_array('constraint',app.nspname,app.relname,c.conname,pg_get_constraintdef(c.oid),c.convalidated)::text
            FROM app JOIN pg_constraint c ON c.conrelid=app.oid
        UNION ALL SELECT json_build_array('index',app.nspname,app.relname,pg_get_indexdef(i.indexrelid),i.indisvalid)::text
            FROM app JOIN pg_index i ON i.indrelid=app.oid
        UNION ALL SELECT json_build_array('sequence',app.nspname,app.relname,s.seqtypid::regtype,s.seqstart,s.seqincrement,
            s.seqmax,s.seqmin,s.seqcache,s.seqcycle,owner.nspname,owner.relname,a.attname,d.deptype)::text
            FROM app JOIN pg_sequence s ON s.seqrelid=app.oid
            LEFT JOIN pg_depend d ON d.classid='pg_class'::regclass AND d.objid=app.oid
                AND d.refclassid='pg_class'::regclass AND d.deptype IN ('a','i')
            LEFT JOIN app owner ON owner.oid=d.refobjid
            LEFT JOIN pg_attribute a ON a.attrelid=d.refobjid AND a.attnum=d.refobjsubid
    ) definitions ORDER BY definition COLLATE \"C\"").select().await?;
    rows.into_iter().map(|row| row.try_get(0)).collect()
}

#[cfg(feature = "sqlite")]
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
                    Ok(())
                }).await?;
                plan.confirm_compaction();
                super::maintenance::recorded_fleet(
                    registry, &revisions, crate::persistent_registry::DatabaseOperation::CompactHistory, false,
                    async |tx, receipts| {
                        super::maintenance::snapshot::check_compaction_fleet(tx, &ids).await?;
                        let mut failure = None;
                        for (revision, receipt) in revisions.iter().zip(receipts) {
                            if failure.is_some() {
                                crate::persistent_registry::settle_offline_receipt(tx, *receipt, None).await?;
                                continue;
                            }
                            let result = self.maintain_admitted(revision,&plan).await.map(Ok);
                            super::maintenance::record_transaction_result(tx, *receipt, &result).await?;
                            if let Err(error) = result {
                                failure = Some(error);
                            }
                        }
                        Ok(failure.map_or(Ok(()), Err))
                    }
                ).await?
            }.await;
            attempt.finish(result)
        }

        /// Export the verified current unseeded migration manifest and schema catalog.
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
                let mut plan=Plan::new(steps,&[],Operation::Migrate,Mode::Preview)?;
                plan.schema=Some(task);
                let _guard=self.registry.lock_stopped_workers()?;
                let report = self.registry.transact(async |tx|{
                    tx.query("UPDATE tenancy_registry_meta SET schema_version=schema_version WHERE singleton=1").statement().await?;
                    self.registry.check_drained(tx,expected,true,None).await?;
                    self.maintain_admitted(expected,&plan).await
                }).await?;
                if mode == Mode::Preview {
                    return Ok(report);
                }
                let mut apply=Plan::new(steps,&[],Operation::Migrate,mode)?;
                apply.schema=Some(task);
                apply.reviewed=Some(&report.changes);
                let (id, result) = super::maintenance::recorded_fleet(
                    &self.registry, &[expected], crate::persistent_registry::DatabaseOperation::Migrate, true,
                    async |tx, receipts| {
                        let result = self.maintain_admitted(expected,&apply).await.map(Ok);
                        super::maintenance::record_transaction_result(tx, receipts[0], &result).await?;
                        Ok((receipts[0], result?))
                    }
                ).await?;
                drop(_guard);
                let report = result?;
                super::events::DatabaseChange::registered(expected, Some(id), crate::persistent_registry::DatabaseOperation::Migrate).confirmed(&report).await;
                Ok(report)
            }.await;
            attempt.finish(result)
        }
    };
}
#[cfg(feature = "sqlite")]
pub(in crate::database) use schema_api;
