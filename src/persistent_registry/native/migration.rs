//! Explicit, identity-only shadow import from an eligible legacy SQLite
//! registry into a fresh native V4 staging store. Never an authority cutover.

use super::{NativeRegistry, RECEIPT_VERSION, hex, key};
use crate::audit::Action;
use crate::persistent_registry::{
    RegistryError, RegistryRecord, SqliteRegistry, StoredRecord, domains,
};
use laravel::db::{Driver, FromRow, Transaction};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fmt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyImportError {
    UnsupportedSourceState,
    TargetNotEmpty,
    SourceChanged,
    SameStore,
    TargetVersion,
}

impl fmt::Display for LegacyImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnsupportedSourceState => "legacy registry contains unsupported state; migration requires independent reconciliation",
            Self::TargetNotEmpty => "native staging target is not empty; inspect it without overwriting",
            Self::SourceChanged => "legacy migration preview no longer matches the selected stores or snapshot",
            Self::SameStore => "source and native staging target must be separate physical stores",
            Self::TargetVersion => "legacy import requires an explicitly initialized native V4 staging target",
        })
    }
}
impl std::error::Error for LegacyImportError {}

/// An opaque, exact snapshot description. No records, credentials, leases or
/// authorization grants are exported to the caller.
#[derive(Clone, PartialEq, Eq)]
pub struct LegacyImportPreview {
    source_store: String,
    target_store: String,
    digest: [u8; 32],
    active: usize,
    retired: usize,
    domains: usize,
}

impl LegacyImportPreview {
    pub fn active_count(&self) -> usize {
        self.active
    }
    pub fn retired_count(&self) -> usize {
        self.retired
    }
    pub fn domain_count(&self) -> usize {
        self.domains
    }
    pub fn fingerprint(&self) -> String {
        hex(&self.digest)
    }
}

struct Snapshot {
    preview: LegacyImportPreview,
    records: Vec<(RegistryRecord, Vec<String>)>,
}

#[derive(FromRow)]
struct Object {
    name: String,
    kind: String,
}
#[derive(FromRow)]
struct Name {
    domain: String,
}

// Refuse *all* unsupported or historical state, rather than copying just
// the visible tenants and silently discarding leases, receipts or pools.
async fn verify_source(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    #[derive(FromRow)]
    struct Column {
        name: String,
        hidden: i64,
    }
    // Include hidden and generated columns. The snapshot must account for
    // every field in the three source tables that may contain data.
    for (table, expected) in [
        (
            "tenancy_registry_meta",
            "singleton,registry_id,schema_version",
        ),
        (
            "tenancy_registry",
            "identity,revision,active,primary_domain,metadata",
        ),
        ("tenancy_aliases", "domain,identity"),
    ] {
        let columns = tx
            .query("SELECT name, hidden FROM pragma_table_xinfo(?) ORDER BY cid")
            .bind(table)
            .select_as::<Column>()
            .await?;
        if columns.iter().any(|column| column.hidden != 0)
            || !columns
                .iter()
                .map(|column| column.name.as_str())
                .eq(expected.split(','))
        {
            return Err(LegacyImportError::UnsupportedSourceState.into());
        }
    }
    if tx
        .query("SELECT COUNT(*) FROM tenancy_registry_meta")
        .scalar::<i64>()
        .await?
        != Some(1)
    {
        return Err(LegacyImportError::UnsupportedSourceState.into());
    }
    let objects = tx
        .query("SELECT name,type AS kind FROM sqlite_schema WHERE sql IS NOT NULL")
        .select_as::<Object>()
        .await?;
    for object in objects {
        let count = match (object.kind.as_str(), object.name.as_str()) {
            ("table", "tenancy_registry_meta" | "tenancy_registry" | "tenancy_aliases")
            | ("view", "tenancy_domains")
            | (
                "index",
                "tenancy_alias_owner"
                | "tenancy_registry_lease_owner"
                | "tenancy_lifecycle_tenant"
                | "tenancy_slots_state"
                | "tenancy_database_events_unresolved",
            )
            | ("trigger", "tenancy_reserved" | "tenancy_retirement") => continue,
            ("table", "tenancy_registry_leases") => "SELECT COUNT(*) FROM tenancy_registry_leases",
            ("table", "tenancy_reconciled") => "SELECT COUNT(*) FROM tenancy_reconciled",
            ("table", "tenancy_database_events") => "SELECT COUNT(*) FROM tenancy_database_events",
            ("table", "tenancy_lifecycle") => "SELECT COUNT(*) FROM tenancy_lifecycle",
            ("table", "tenancy_maintenance") => "SELECT COUNT(*) FROM tenancy_maintenance",
            ("table", "tenancy_exceptions") => "SELECT COUNT(*) FROM tenancy_exceptions",
            ("table", "tenancy_pools") => "SELECT COUNT(*) FROM tenancy_pools",
            ("table", "tenancy_slots") => "SELECT COUNT(*) FROM tenancy_slots",
            ("table", "tenancy_link_intents") => "SELECT COUNT(*) FROM tenancy_link_intents",
            ("table", "sqlite_sequence") => "SELECT COUNT(*) FROM sqlite_sequence",
            _ => return Err(LegacyImportError::UnsupportedSourceState.into()),
        };
        if tx.query(count).scalar::<i64>().await? != Some(0) {
            return Err(LegacyImportError::UnsupportedSourceState.into());
        }
    }
    // Both tables are compulsory even on an otherwise empty source.
    if !tx.schema().has_table("tenancy_registry_leases").await?
        || !tx.schema().has_table("tenancy_reconciled").await?
    {
        return Err(LegacyImportError::UnsupportedSourceState.into());
    }
    Ok(())
}

fn hash_field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
}

async fn snapshot(
    tx: &mut Transaction<'_>,
    source: &SqliteRegistry,
    target: &NativeRegistry,
) -> laravel::Result<Snapshot> {
    verify_source(tx).await?;
    let mut records = Vec::new();
    let mut seen = HashSet::new();
    let mut domains_seen = HashSet::new();
    let mut active = 0;
    let mut retired = 0;
    let mut alias_count = 0usize;
    let mut hash = Sha256::new();
    hash_field(&mut hash, b"rust-tenancy-lab:legacy-identity-preview-v1");
    hash_field(&mut hash, source.store_id().as_bytes());
    hash_field(&mut hash, target.store.as_bytes());
    for row in tx
        .query("SELECT identity,revision,active,metadata FROM tenancy_registry ORDER BY identity")
        .select_as::<StoredRecord>()
        .await?
    {
        let record = row.validate(source.store_id())?;
        let id = record.tenant_id();
        if !seen.insert(id.clone()) {
            return Err(RegistryError::CorruptRecord.into());
        }
        let primary = tx.query("SELECT primary_domain AS domain FROM tenancy_registry WHERE identity=? AND primary_domain IS NOT NULL")
            .bind(id.canonical_bytes()).select_as::<Name>().await?;
        let aliases = tx
            .query("SELECT domain FROM tenancy_aliases WHERE identity=? ORDER BY domain")
            .bind(id.canonical_bytes())
            .select_as::<Name>()
            .await?;
        if primary.len() > 1 || (primary.is_empty() && !aliases.is_empty()) {
            return Err(RegistryError::CorruptRecord.into());
        }
        alias_count = alias_count
            .checked_add(aliases.len())
            .ok_or(RegistryError::CorruptRecord)?;
        let names = primary
            .into_iter()
            .chain(aliases)
            .map(|row| row.domain)
            .collect::<Vec<_>>();
        if !record.is_active() && !names.is_empty() {
            return Err(RegistryError::CorruptRecord.into());
        }
        for name in &names {
            if domains::normalize(name)? != *name || !domains_seen.insert(name.clone()) {
                return Err(RegistryError::CorruptRecord.into());
            }
        }
        if names
            .get(1..)
            .is_some_and(|aliases| aliases.windows(2).any(|pair| pair[0] >= pair[1]))
        {
            return Err(RegistryError::CorruptRecord.into());
        }
        hash_field(&mut hash, &id.canonical_bytes());
        hash_field(&mut hash, &record.revision().number().to_be_bytes());
        hash_field(&mut hash, &[u8::from(record.is_active())]);
        hash_field(&mut hash, record.metadata().encode()?.as_bytes());
        hash_field(&mut hash, &(names.len() as u64).to_be_bytes());
        for name in &names {
            hash_field(&mut hash, name.as_bytes());
        }
        if record.is_active() {
            active += 1;
        } else {
            retired += 1;
        }
        records.push((record, names));
    }
    if tx
        .query("SELECT COUNT(*) FROM tenancy_aliases")
        .scalar::<i64>()
        .await?
        != Some(i64::try_from(alias_count)?)
    {
        return Err(RegistryError::CorruptRecord.into());
    }
    Ok(Snapshot {
        preview: LegacyImportPreview {
            source_store: source.store_id().to_owned(),
            target_store: target.store.clone(),
            digest: hash.finalize().into(),
            active,
            retired,
            domains: domains_seen.len(),
        },
        records,
    })
}

async fn require_empty(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for sql in [
        "SELECT COUNT(*) FROM tenancy_revisions",
        "SELECT COUNT(*) FROM tenancy_domain_order",
        "SELECT COUNT(*) FROM tenancy_native_leases",
        "SELECT COUNT(*) FROM tenancy_native_pending",
        "SELECT COUNT(*) FROM tenancy_native_maintenance",
        "SELECT COUNT(*) FROM tenancy_native_receipts",
    ] {
        if tx.query(sql).scalar::<i64>().await? != Some(0) {
            return Err(LegacyImportError::TargetNotEmpty.into());
        }
    }
    Ok(())
}

impl NativeRegistry {
    fn check_import_target(&self, source: &SqliteRegistry) -> laravel::Result<()> {
        self.authority.require_central()?;
        source.verifier().require_central()?;
        if self.version != RECEIPT_VERSION {
            return Err(LegacyImportError::TargetVersion.into());
        }
        if self.store == source.store_id() {
            return Err(LegacyImportError::SameStore.into());
        }
        if let Some(file) = &self.file {
            let handle = same_file::Handle::from_file(file.try_clone()?)?;
            if handle == source.registry_file {
                return Err(LegacyImportError::SameStore.into());
            }
        }
        Ok(())
    }

    /// Read-only eligibility preview. Requires the legacy exclusive worker
    /// guard and a separate, empty native V4 target. The guard is released
    /// when this call returns; import rechecks both stores and the digest.
    pub async fn preview_legacy_import(
        &self,
        source: &SqliteRegistry,
    ) -> laravel::Result<LegacyImportPreview> {
        let attempt = self
            .authority
            .attempt(Action::DatabaseMaintenance, None, None);
        attempt.finish(self.try_preview(source).await)
    }

    async fn try_preview(&self, source: &SqliteRegistry) -> laravel::Result<LegacyImportPreview> {
        self.check_import_target(source)?;
        let _exclusive = source.lock_stopped_workers()?;
        source
            .transact(async |tx| {
                let snapshot = snapshot(tx, source, self).await?;
                self.transact(false, async |target| require_empty(target).await)
                    .await?;
                Ok(snapshot.preview)
            })
            .await
    }

    /// Copy only an exact eligible identity/domain snapshot to a separate
    /// empty staging target. Preserve typed IDs, metadata, tombstones and
    /// revision numbers, but bind copies to the target's distinct store ID.
    /// No source writes, schema changes, authority activation or cleanup.
    /// A possibly committed target after a lost response must be inspected;
    /// a nonempty target is never overwritten or automatically rolled back.
    pub async fn import_legacy_staging(
        &self,
        source: &SqliteRegistry,
        preview: &LegacyImportPreview,
    ) -> laravel::Result<LegacyImportPreview> {
        let attempt = self
            .authority
            .attempt(Action::DatabaseMaintenance, None, None);
        attempt.finish(self.try_import(source, preview).await)
    }

    async fn try_import(
        &self,
        source: &SqliteRegistry,
        preview: &LegacyImportPreview,
    ) -> laravel::Result<LegacyImportPreview> {
        self.check_import_target(source)?;
        let _exclusive = source.lock_stopped_workers()?;
        source.transact(async |tx| {
            let snapshot = snapshot(tx,source,self).await?;
            if &snapshot.preview != preview { return Err(LegacyImportError::SourceChanged.into()); }
            self.transact(true,async |target| {
                require_empty(target).await?;
                for (record,names) in &snapshot.records {
                    let id = record.tenant_id();
                    if self.application { super::application::enroll(target,id).await?; }
                    target.query(match target.driver() {
                        Driver::Postgres => "INSERT INTO tenancy_revisions(identity_hash,identity_hex,revision,active,metadata) VALUES($1,$2,$3,$4,$5)",
                        _ => "INSERT INTO tenancy_revisions(identity_hash,identity_hex,revision,active,metadata) VALUES(?,?,?,?,?)",
                    }).bind(key(id)).bind(hex(&id.canonical_bytes())).bind(record.revision().number())
                        .bind(i64::from(record.is_active())).bind(record.metadata().encode()?).statement().await?;
                    self.write_names(target,id,names).await?;
                    let actual = self.read(target,id).await?.ok_or(RegistryError::CorruptRecord)?;
                    if actual.tenant_id()!=id || actual.revision().number()!=record.revision().number()
                        || actual.is_active()!=record.is_active() || actual.metadata()!=record.metadata()
                        || self.names(target,id).await? != *names {
                        return Err(RegistryError::CorruptRecord.into());
                    }
                }
                if target.query("SELECT COUNT(*) FROM tenancy_revisions").scalar::<i64>().await? != Some(i64::try_from(snapshot.records.len())?)
                    || target.query("SELECT COUNT(*) FROM tenancy_domain_order").scalar::<i64>().await? != Some(i64::try_from(snapshot.preview.domains)?) {
                    return Err(RegistryError::CorruptRecord.into());
                }
                source.verifier().require_central()?;
                Ok(())
            }).await?;
            Ok(snapshot.preview)
        }).await
    }
}

#[cfg(test)]
#[path = "migration_tests.rs"]
mod tests;
