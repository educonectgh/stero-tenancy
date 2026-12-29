//! Experimental driver-independent **central identity and domain storage**.
//! This uses a dedicated native Laravel connection. It is not yet a backend
//! for DurableAuthority: leases, receipts, pending pools and recovery must be
//! ported before replacing SqliteRegistry in any protected execution path.

use super::{
    MAX_GENERATION_ATTEMPTS, RegistryError, RegistryRecord, RegistryRevision, TenantIdGenerator,
    TenantMetadata, domains, generation,
};
use crate::{AuthorityVerifier, TenantId, TenantNamespace, TenantRegistry, scope::within_central};
use laravel::{
    config::database::{ConnectionConfig, Database},
    db::{Connection, DatabaseManager, Driver, FromRow, Transaction},
    str::Uuid,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, AtomicI64, Ordering},
};

const VERSION: i64 = 1;

/// Canonical identity hash indexes a compact, dialect-neutral key. Always
/// compare the complete encoded identity as well; a digest is not identity.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut result, "{byte:02x}").expect("write to String");
    }
    result
}

fn key(id: &TenantId) -> String {
    hex(&Sha256::digest(id.canonical_bytes()))
}

fn decode(value: &str) -> laravel::Result<TenantId> {
    if value.len() > 798 || !value.len().is_multiple_of(2) || !value.is_ascii() {
        return Err(RegistryError::CorruptRecord.into());
    }
    let bytes = (0..value.len())
        .step_by(2)
        .map(|offset| {
            u8::from_str_radix(&value[offset..offset + 2], 16)
                .map_err(|_| RegistryError::CorruptRecord)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if hex(&bytes) != value {
        return Err(RegistryError::CorruptRecord.into());
    }
    TenantId::from_canonical_bytes(&bytes).map_err(|_| RegistryError::CorruptRecord.into())
}

#[derive(FromRow)]
struct Marker {
    singleton: i64,
    store_id: String,
    schema_version: i64,
    serial: i64,
}

#[derive(FromRow)]
struct Row {
    identity_hash: String,
    identity_hex: String,
    revision: i64,
    active: i64,
    metadata: String,
}

impl Row {
    fn validate(self, store: &str) -> laravel::Result<RegistryRecord> {
        let id = decode(&self.identity_hex)?;
        if self.identity_hash != key(&id) || self.revision <= 0 || !matches!(self.active, 0 | 1) {
            return Err(RegistryError::CorruptRecord.into());
        }
        Ok(RegistryRecord {
            version: RegistryRevision {
                registry_id: store.to_owned(),
                id,
                revision: self.revision,
            },
            active: self.active == 1,
            metadata: TenantMetadata::parse(&self.metadata)
                .map_err(|_| RegistryError::CorruptRecord)?,
        })
    }
}

#[derive(FromRow)]
struct DomainRow {
    domain: String,
    identity_hash: String,
    domain_order: i64,
}

#[derive(FromRow)]
struct DomainMatch {
    domain: String,
    identity_hash: String,
    identity_hex: String,
    revision: i64,
    active: i64,
    metadata: String,
}

/// Dedicated store. Supply a typed central connection with a reviewed native
/// schema and independent database account. Do not pass a tenant connection.
/// The marker, canonical IDs and domain namespace are validated before use.
pub struct NativeRegistry {
    authority: AuthorityVerifier,
    connection: Connection,
    file: Option<std::fs::File>,
    store: String,
    // This is an in-process lower bound from confirmed transactions, not a
    // persisted checksum or an independent cross-process trust anchor.
    observed_serial: AtomicI64,
    integrity_failed: AtomicBool,
}

fn connect(
    central: &ConnectionConfig,
    tenants: &[ConnectionConfig],
) -> laravel::Result<(Connection, Option<std::fs::File>)> {
    let (config, file) = crate::provider::central::registry_target(central, tenants)?;
    Ok((
        DatabaseManager::new(&Database::default(), ".").connect(config)?,
        file,
    ))
}

async fn marker(tx: &mut Transaction<'_>) -> laravel::Result<Marker> {
    let mut markers = tx
        .query("SELECT singleton, store_id, schema_version, serial FROM tenancy_meta")
        .select_as::<Marker>()
        .await?;
    if markers.len() != 1 {
        return Err(RegistryError::InvalidStore.into());
    }
    let row = markers.pop().ok_or(RegistryError::InvalidStore)?;
    let uuid = row
        .store_id
        .parse::<Uuid>()
        .map_err(|_| RegistryError::InvalidStore)?;
    if row.singleton != 1
        || row.schema_version != VERSION
        || row.serial < 0
        || uuid.to_string() != row.store_id
    {
        return Err(RegistryError::InvalidStore.into());
    }
    Ok(row)
}

// Check the shape before writing the initialization marker. An older
// published 0002 template lacks domain_order; never partially initialize
// that layout or silently overwrite the application's migration files.
async fn verify_columns(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // A renamed or independently initialized registry must never silently
    // supersede an older native store or the SQLite durable authority.
    for name in [
        "tenancy_native_meta",
        "tenancy_native_tenants",
        "tenancy_native_domains",
        "tenancy_registry_meta",
        "tenancy_registry",
    ] {
        if tx.schema().has_table(name).await? || tx.schema().has_view(name).await? {
            return Err(std::io::Error::other(
                "legacy central registry schema detected; preserve its data and review a forward migration before opening or initializing",
            )
            .into());
        }
    }
    for (table, primary) in [
        ("tenancy_meta", "singleton"),
        ("tenants", "identity_hash"),
        ("domains", "domain"),
    ] {
        let expected: &[(&str, usize)] = match primary {
            "singleton" => &[
                ("singleton", 0),
                ("store_id", 36),
                ("schema_version", 0),
                ("serial", 0),
            ],
            "domain" => &[("domain", 253), ("identity_hash", 64), ("domain_order", 0)],
            _ => &[
                ("identity_hash", 64),
                ("identity_hex", 1),
                ("revision", 0),
                ("active", 0),
                ("metadata", 1),
            ],
        };
        let columns = tx.schema().columns(table).await?;
        if columns.len() != expected.len()
            || columns.iter().zip(expected).any(|(col, &(name, size))| {
                let kind = match (tx.driver(), size) {
                    (Driver::Sqlite, 0) => "integer".to_owned(),
                    (Driver::MariaDb, 0) => "bigint(20)".to_owned(),
                    (_, 0) => "bigint".to_owned(),
                    (Driver::MySql | Driver::MariaDb, 1) => "longtext".to_owned(),
                    (_, 1) => "text".to_owned(),
                    (Driver::Sqlite, _) => "varchar".to_owned(),
                    (Driver::Postgres, n) => format!("character varying({n})"),
                    (_, n) => format!("varchar({n})"),
                };
                col.name != name
                    || col.nullable
                    || col.auto_increment
                    || !col.type_name.eq_ignore_ascii_case(&kind)
                    || col.default.as_ref().is_some_and(|value| {
                        name != "domain_order" || value.trim_matches('\'') != "0"
                    })
            })
        {
            return Err(RegistryError::InvalidStore.into());
        }
        let indexes = tx.schema().indexes(table).await?;
        if indexes.iter().filter(|index| index.unique).count()
            != if primary == "domain" { 2 } else { 1 }
            || !indexes
                .iter()
                .any(|index| index.primary && index.unique && index.columns == [primary])
            || (table == "domains"
                && !indexes.iter().any(|index| {
                    index.unique && index.columns == ["identity_hash", "domain_order"]
                }))
        {
            return Err(RegistryError::InvalidStore.into());
        }
    }
    let keys = tx.schema().foreign_keys("domains").await?;
    use laravel::db::schema::ReferentialAction::{NoAction, Restrict};
    if keys.len() != 1
        || !matches!(keys[0].on_delete, NoAction | Restrict)
        || !matches!(keys[0].on_update, NoAction | Restrict)
        || !tx
            .schema()
            .foreign_keys("tenancy_meta")
            .await?
            .is_empty()
        || !tx
            .schema()
            .foreign_keys("tenants")
            .await?
            .is_empty()
        || keys[0].columns != ["identity_hash"]
        || keys[0].foreign_table != "tenants"
        || keys[0].foreign_columns != ["identity_hash"]
    {
        return Err(RegistryError::InvalidStore.into());
    }
    let valid = match tx.driver() {
        Driver::Sqlite => {
            tx.query("PRAGMA foreign_keys").scalar::<i64>().await? == Some(1)
            && tx.query("SELECT COUNT(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name IN ('tenancy_meta','tenants','domains')").scalar::<i64>().await? == Some(0)
            && tx.query("SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name IN ('tenancy_meta','tenants','domains') AND lower(sql) NOT LIKE '%check%' AND lower(sql) NOT LIKE '%collate%' AND lower(sql) NOT LIKE '%generated%' AND lower(sql) NOT LIKE '%conflict%'").scalar::<i64>().await? == Some(3)
        }
        Driver::Postgres => tx.query("SELECT count(*) FROM pg_catalog.pg_class c
            WHERE c.relnamespace='public'::regnamespace AND c.relname IN ('tenancy_meta','tenants','domains')
            AND c.relkind='r' AND NOT c.relispartition AND NOT c.relrowsecurity AND c.relowner=current_user::regrole
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_trigger WHERE tgrelid=c.oid AND NOT tgisinternal)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_constraint WHERE conrelid=c.oid AND (contype='c' OR NOT convalidated OR condeferrable))
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid=c.oid AND attgenerated<>'')
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_inherits WHERE inhrelid=c.oid OR inhparent=c.oid)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_rewrite WHERE ev_class=c.oid)").scalar::<i64>().await? == Some(3),
        Driver::MySql | Driver::MariaDb => {
            crate::provider::central::require_trigger_visibility(tx).await?;
            tx.query("SELECT COUNT(*) FROM information_schema.tables t WHERE t.table_schema = DATABASE()
                AND t.table_name IN ('tenancy_meta','tenants','domains')
                AND t.engine = 'InnoDB' AND t.table_type='BASE TABLE' AND @@foreign_key_checks=1
                AND NOT EXISTS (SELECT 1 FROM information_schema.triggers WHERE event_object_schema=DATABASE() AND event_object_table=t.table_name)
                AND NOT EXISTS (SELECT 1 FROM information_schema.table_constraints k WHERE k.table_schema=DATABASE() AND k.table_name=t.table_name AND k.constraint_type='CHECK')
                AND NOT EXISTS (SELECT 1 FROM information_schema.statistics s WHERE s.table_schema=DATABASE() AND s.table_name=t.table_name AND s.sub_part IS NOT NULL)
                AND NOT EXISTS (SELECT 1 FROM information_schema.columns a WHERE a.table_schema=DATABASE() AND a.table_name=t.table_name AND a.extra LIKE '%GENERATED%')").scalar::<i64>().await? == Some(3)
        }
    };
    if !valid {
        return Err(RegistryError::InvalidStore.into());
    }
    tx.query(
        "SELECT singleton, store_id, schema_version, serial FROM tenancy_meta WHERE 1 = 0",
    )
    .select_as::<Marker>()
    .await
    .map_err(|_| RegistryError::InvalidStore)?;
    tx.query("SELECT identity_hash, identity_hex, revision, active, metadata FROM tenants WHERE 1 = 0")
        .select_as::<Row>().await.map_err(|_| RegistryError::InvalidStore)?;
    tx.query("SELECT domain, identity_hash, domain_order FROM domains WHERE 1 = 0")
        .select_as::<DomainRow>()
        .await
        .map_err(|_| RegistryError::InvalidStore)?;
    Ok(())
}

impl NativeRegistry {
    /// Initialize only an empty, already migrated central schema. Native DDL
    /// remains an explicit Laravel migration operation and is never run here.
    pub async fn initialize(
        authority: &AuthorityVerifier,
        central: &ConnectionConfig,
        tenants: &[ConnectionConfig],
    ) -> laravel::Result<Self> {
        authority.require_central()?;
        let (connection, file) = connect(central, tenants)?;
        let store = generation::new_registry_id()?;
        within_central(authority, async {
            Box::pin(connection.transaction(async |tx| {
                crate::provider::central::verify_target(tx,connection.configuration(),file.as_ref()).await?;
                verify_columns(tx).await?;
                for sql in [
                    "SELECT COUNT(*) FROM tenancy_meta",
                    "SELECT COUNT(*) FROM tenants",
                    "SELECT COUNT(*) FROM domains",
                ] {
                    if tx.query(sql).scalar::<i64>().await? != Some(0) {
                        return Err(RegistryError::InvalidStore.into());
                    }
                }
                tx.query(match tx.driver() {
                Driver::Postgres => "INSERT INTO tenancy_meta(singleton, store_id, schema_version, serial) VALUES (1, $1, $2, 0)",
                _ => "INSERT INTO tenancy_meta(singleton, store_id, schema_version, serial) VALUES (1, ?, ?, 0)",
            })
                    .bind(store.as_str()).bind(VERSION).statement().await?;
                let marker = marker(tx).await?;
                if marker.store_id != store || marker.serial != 0 {
                    return Err(RegistryError::InvalidStore.into());
                }
                authority.require_central()?;
                Ok(())
            })).await
        }).await??;
        Ok(Self {
            authority: authority.clone(),
            connection,
            file,
            store,
            observed_serial: AtomicI64::new(0),
            integrity_failed: AtomicBool::new(false),
        })
    }

    /// Reopen without DDL, adoption or implicit initialization. Never select
    /// this experimental store automatically in the durable runtime.
    pub async fn open(
        authority: &AuthorityVerifier,
        central: &ConnectionConfig,
        tenants: &[ConnectionConfig],
    ) -> laravel::Result<Self> {
        authority.require_central()?;
        let (connection, file) = connect(central, tenants)?;
        let marker = within_central(authority, async {
            Box::pin(connection.transaction(async |tx| {
                crate::provider::central::verify_target(
                    tx,
                    connection.configuration(),
                    file.as_ref(),
                )
                .await?;
                verify_columns(tx).await?;
                let marker = marker(tx).await?;
                authority.require_central()?;
                Ok(marker)
            }))
            .await
        })
        .await??;
        Ok(Self {
            authority: authority.clone(),
            connection,
            file,
            store: marker.store_id,
            observed_serial: AtomicI64::new(marker.serial),
            integrity_failed: AtomicBool::new(false),
        })
    }

    pub fn driver(&self) -> Driver {
        self.connection.driver()
    }

    fn require_integrity(&self) -> laravel::Result<()> {
        if self.integrity_failed.load(Ordering::Acquire) {
            return Err(RegistryError::InvalidStore.into());
        }
        Ok(())
    }

    fn reject_integrity(&self, error: RegistryError) -> laravel::Error {
        // Definitive metadata violations quarantine this handle. A caller
        // cannot clear the flag or silently fall back to a different store.
        self.integrity_failed.store(true, Ordering::Release);
        error.into()
    }

    async fn checked_marker(&self, tx: &mut Transaction<'_>) -> laravel::Result<Marker> {
        let row = match marker(tx).await {
            Ok(row) => row,
            Err(error) => {
                if error.downcast_ref::<RegistryError>() == Some(&RegistryError::InvalidStore) {
                    self.integrity_failed.store(true, Ordering::Release);
                }
                // Do not permanently quarantine on an ordinary I/O error
                // such as a transient lock timeout, but deny this operation.
                return Err(error);
            }
        };
        if row.store_id != self.store {
            return Err(self.reject_integrity(RegistryError::ForeignStore));
        }
        Ok(row)
    }

    fn check_revision(&self, expected: &RegistryRevision) -> laravel::Result<()> {
        self.authority.require_central()?;
        if expected.registry_id != self.store {
            return Err(RegistryError::ForeignStore.into());
        }
        Ok(())
    }

    async fn transact<T>(
        &self,
        write: bool,
        operation: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        self.authority.require_central()?;
        self.require_integrity()?;
        // Sample before the transaction begins. A concurrent read may
        // legitimately complete after a newer write; comparing against a
        // moving floor inside that older snapshot would be a false alarm.
        let floor = self.observed_serial.load(Ordering::Acquire);
        let (result, serial) = within_central(&self.authority, Box::pin(self.connection.transaction(async |tx| {
            crate::provider::central::verify_target(tx,self.connection.configuration(),self.file.as_ref()).await?;
            self.require_integrity()?;
            if write {
                // Write the fixed marker *before* any read. PostgreSQL/MySQL/
                // MariaDB row locks and SQLite writer serialization provide
                // one linearization point for all compliant registry writers.
                let count = tx.query(match tx.driver() {
                Driver::Postgres => "UPDATE tenancy_meta SET serial = serial + 1 WHERE singleton = 1 AND store_id = $1 AND schema_version = $2 AND serial >= 0 AND serial < $3",
                _ => "UPDATE tenancy_meta SET serial = serial + 1 WHERE singleton = 1 AND store_id = ? AND schema_version = ? AND serial >= 0 AND serial < ?",
            })
                    .bind(self.store.as_str()).bind(VERSION).bind(i64::MAX).update().await?;
                if count != 1 {
                    // Classify a missing, invalid or replaced marker before
                    // quarantining for a failed guarded update (e.g. serial
                    // exhaustion).
                    self.checked_marker(tx).await?;
                    return Err(self.reject_integrity(RegistryError::InvalidStore));
                }
            }
            let before = self.checked_marker(tx).await?.serial;
            if before < floor || (write && before == floor) {
                return Err(self.reject_integrity(RegistryError::InvalidStore));
            }
            let result = operation(tx).await?;
            let after = self.checked_marker(tx).await?.serial;
            // One write transaction owns the marker lock, and none of its
            // tenant/domain operations may change metadata again. Read-only
            // transactions may observe a concurrent committed increment.
            if after < before || (write && after != before) {
                return Err(self.reject_integrity(RegistryError::InvalidStore));
            }
            self.require_integrity()?;
            self.authority.require_central()?;
            Ok((result, after))
        }))).await??;
        // Never remember a serial from an aborted/uncertain transaction.
        self.observed_serial.fetch_max(serial, Ordering::AcqRel);
        self.require_integrity()?;
        Ok(result)
    }

    async fn read(
        &self,
        tx: &mut Transaction<'_>,
        id: &TenantId,
    ) -> laravel::Result<Option<RegistryRecord>> {
        let rows = tx.query(match tx.driver() {
                Driver::Postgres => "SELECT identity_hash, identity_hex, revision, active, metadata FROM tenants WHERE identity_hash = $1",
                _ => "SELECT identity_hash, identity_hex, revision, active, metadata FROM tenants WHERE identity_hash = ?",
            })
            .bind(key(id)).select_as::<Row>().await?;
        if rows.len() > 1 {
            return Err(RegistryError::CorruptRecord.into());
        }
        let record = rows
            .into_iter()
            .next()
            .map(|row| row.validate(&self.store))
            .transpose()?;
        if record.as_ref().is_some_and(|row| row.tenant_id() != id) {
            return Err(RegistryError::CorruptRecord.into());
        }
        Ok(record)
    }

    async fn current(
        &self,
        tx: &mut Transaction<'_>,
        expected: &RegistryRevision,
    ) -> laravel::Result<RegistryRecord> {
        self.check_revision(expected)?;
        self.read(tx, expected.tenant_id())
            .await?
            .filter(|record| record.is_active() && record.revision() == expected)
            .ok_or_else(|| RegistryError::StaleRevision.into())
    }

    pub async fn create(
        &self,
        id: &TenantId,
        metadata: &TenantMetadata,
    ) -> laravel::Result<RegistryRecord> {
        self.transact(true, async |tx| {
            if self.read(tx, id).await?.is_some() { return Err(RegistryError::DuplicateIdentity.into()); }
            tx.query(match tx.driver() {
                Driver::Postgres => "INSERT INTO tenants(identity_hash, identity_hex, revision, active, metadata) VALUES ($1, $2, 1, 1, $3)",
                _ => "INSERT INTO tenants(identity_hash, identity_hex, revision, active, metadata) VALUES (?, ?, 1, 1, ?)",
            })
                .bind(key(id)).bind(hex(&id.canonical_bytes())).bind(metadata.encode()?).statement().await?;
            self.read(tx, id).await?.ok_or_else(|| RegistryError::CorruptRecord.into())
        }).await
    }

    pub async fn create_generated<G: TenantIdGenerator>(
        &self,
        generator: &G,
        namespace: Option<&TenantNamespace>,
        metadata: &TenantMetadata,
        attempts: u8,
    ) -> laravel::Result<RegistryRecord> {
        self.authority.require_central()?;
        if !(1..=MAX_GENERATION_ATTEMPTS).contains(&attempts) {
            return Err(RegistryError::InvalidGenerator.into());
        }
        for _ in 0..attempts {
            self.authority.require_central()?;
            let id = generator.generate()?;
            let id = match namespace {
                Some(namespace) => id
                    .with_namespace(namespace)
                    .map_err(|_| RegistryError::InvalidIdentity)?,
                None if id.namespace().is_none() => id,
                None => return Err(RegistryError::InvalidIdentity.into()),
            };
            match self.create(&id, metadata).await {
                Err(error)
                    if error.downcast_ref::<RegistryError>()
                        == Some(&RegistryError::DuplicateIdentity) => {}
                result => return result,
            }
        }
        Err(RegistryError::CollisionLimit.into())
    }

    pub async fn get(&self, id: &TenantId) -> laravel::Result<Option<RegistryRecord>> {
        self.transact(false, async |tx| self.read(tx, id).await)
            .await
    }

    pub async fn list(&self) -> laravel::Result<Vec<RegistryRecord>> {
        self.transact(false, async |tx| {
            let rows = tx.query("SELECT identity_hash, identity_hex, revision, active, metadata FROM tenants")
                .select_as::<Row>().await?;
            let mut ids = HashSet::new();
            let mut records = Vec::with_capacity(rows.len());
            for row in rows {
                let record = row.validate(&self.store)?;
                if !ids.insert(record.tenant_id().clone()) { return Err(RegistryError::CorruptRecord.into()); }
                records.push(record);
            }
            records.sort_by_cached_key(|record| record.tenant_id().canonical_bytes());
            Ok(records)
        }).await
    }

    pub async fn verify_current(&self, expected: &RegistryRevision) -> laravel::Result<()> {
        self.check_revision(expected)?;
        self.transact(false, async |tx| {
            self.current(tx, expected).await?;
            Ok(())
        })
        .await
    }

    async fn change(
        &self,
        tx: &mut Transaction<'_>,
        expected: &RegistryRevision,
        metadata: Option<&TenantMetadata>,
        retire: bool,
    ) -> laravel::Result<RegistryRecord> {
        let record = self.current(tx, expected).await?;
        if expected.number() == i64::MAX {
            return Err(RegistryError::RevisionExhausted.into());
        }
        let updated = tx.query(match tx.driver() {
                Driver::Postgres => "UPDATE tenants SET revision = revision + 1, active = $1, metadata = $2 WHERE identity_hash = $3 AND revision = $4 AND active = 1",
                _ => "UPDATE tenants SET revision = revision + 1, active = ?, metadata = ? WHERE identity_hash = ? AND revision = ? AND active = 1",
            })
            .bind(if retire {0i64} else {1i64}).bind(metadata.unwrap_or(record.metadata()).encode()?)
            .bind(key(expected.tenant_id())).bind(expected.number()).update().await?;
        if updated != 1 {
            return Err(RegistryError::StaleRevision.into());
        }
        if retire {
            self.clear_domains(tx, expected.tenant_id()).await?;
        }
        let updated = self
            .read(tx, expected.tenant_id())
            .await?
            .ok_or(RegistryError::CorruptRecord)?;
        if updated.revision().number() != expected.number() + 1 || updated.is_active() == retire {
            return Err(RegistryError::CorruptRecord.into());
        }
        Ok(updated)
    }

    pub async fn replace_metadata(
        &self,
        expected: &RegistryRevision,
        metadata: &TenantMetadata,
    ) -> laravel::Result<RegistryRecord> {
        self.check_revision(expected)?;
        self.transact(true, async |tx| {
            self.change(tx, expected, Some(metadata), false).await
        })
        .await
    }

    pub async fn rotate(&self, expected: &RegistryRevision) -> laravel::Result<RegistryRecord> {
        self.check_revision(expected)?;
        self.transact(true, async |tx| {
            self.change(tx, expected, None, false).await
        })
        .await
    }

    pub async fn retire(&self, expected: &RegistryRevision) -> laravel::Result<RegistryRecord> {
        self.check_revision(expected)?;
        self.transact(true, async |tx| self.change(tx, expected, None, true).await)
            .await
    }

    async fn clear_domains(&self, tx: &mut Transaction<'_>, id: &TenantId) -> laravel::Result<()> {
        tx.query(match tx.driver() {
            Driver::Postgres => "DELETE FROM domains WHERE identity_hash = $1",
            _ => "DELETE FROM domains WHERE identity_hash = ?",
        })
        .bind(key(id))
        .delete()
        .await?;
        Ok(())
    }

    async fn names(&self, tx: &mut Transaction<'_>, id: &TenantId) -> laravel::Result<Vec<String>> {
        let identity = key(id);
        let rows = tx.query(match tx.driver() {
                Driver::Postgres => "SELECT domain, identity_hash, domain_order FROM domains WHERE identity_hash = $1 ORDER BY domain_order",
                _ => "SELECT domain, identity_hash, domain_order FROM domains WHERE identity_hash = ? ORDER BY domain_order",
            })
            .bind(identity.as_str()).select_as::<DomainRow>().await?;
        let mut domains = Vec::new();
        for (index, row) in rows.into_iter().enumerate() {
            if row.identity_hash != identity
                || i64::try_from(index).ok() != Some(row.domain_order)
                || domains::normalize(&row.domain)? != row.domain
                || domains.contains(&row.domain)
            {
                return Err(RegistryError::CorruptRecord.into());
            }
            domains.push(row.domain);
        }
        Ok(domains)
    }

    async fn write_names(
        &self,
        tx: &mut Transaction<'_>,
        id: &TenantId,
        names: &[String],
    ) -> laravel::Result<()> {
        for (index, name) in names.iter().enumerate() {
            if tx
                .query(match tx.driver() {
                    Driver::Postgres => {
                        "SELECT COUNT(*) FROM domains WHERE domain = $1"
                    }
                    _ => "SELECT COUNT(*) FROM domains WHERE domain = ?",
                })
                .bind(name.as_str())
                .scalar::<i64>()
                .await?
                != Some(0)
            {
                return Err(RegistryError::DomainConflict.into());
            }
            tx.query(match tx.driver() {
                Driver::Postgres => "INSERT INTO domains(domain, identity_hash, domain_order) VALUES ($1, $2, $3)",
                _ => "INSERT INTO domains(domain, identity_hash, domain_order) VALUES (?, ?, ?)",
            })
                .bind(name.as_str()).bind(key(id)).bind(i64::try_from(index).map_err(|_| RegistryError::InvalidDomain)?)
                .statement().await?;
        }
        Ok(())
    }

    pub async fn domains(&self, expected: &RegistryRevision) -> laravel::Result<Vec<String>> {
        self.check_revision(expected)?;
        self.transact(false, async |tx| {
            self.current(tx, expected).await?;
            let names = self.names(tx, expected.tenant_id()).await?;
            self.current(tx, expected).await?;
            Ok(names)
        })
        .await
    }

    pub async fn replace_domains(
        &self,
        expected: &RegistryRevision,
        hosts: &[&str],
    ) -> laravel::Result<RegistryRecord> {
        self.check_revision(expected)?;
        let mut names = hosts
            .iter()
            .map(|host| domains::normalize(host))
            .collect::<Result<Vec<_>, _>>()?;
        if names.iter().collect::<HashSet<_>>().len() != names.len() {
            return Err(RegistryError::DomainConflict.into());
        }
        if names.len() > 1 {
            names[1..].sort();
        }
        self.transact(true, async |tx| {
            self.current(tx, expected).await?;
            self.clear_domains(tx, expected.tenant_id()).await?;
            self.write_names(tx, expected.tenant_id(), &names).await?;
            self.change(tx, expected, None, false).await
        })
        .await
    }

    pub async fn resolve_domain(&self, host: &str) -> laravel::Result<Option<RegistryRecord>> {
        self.authority.require_central()?;
        let name = domains::normalize(host)?;
        self.transact(false, async |tx| {
            let rows = tx.query(match tx.driver() {
                Driver::Postgres => "SELECT d.domain, r.identity_hash, r.identity_hex, r.revision, r.active, r.metadata FROM domains d JOIN tenants r ON r.identity_hash = d.identity_hash WHERE d.domain = $1",
                _ => "SELECT d.domain, r.identity_hash, r.identity_hex, r.revision, r.active, r.metadata FROM domains d JOIN tenants r ON r.identity_hash = d.identity_hash WHERE d.domain = ?",
            })
                .bind(name.as_str()).select_as::<DomainMatch>().await?;
            if rows.len() > 1 { return Err(RegistryError::DomainConflict.into()); }
            let owner = rows.into_iter().next().map(|row| {
                if row.domain != name { return Err(RegistryError::CorruptRecord.into()); }
                Row { identity_hash: row.identity_hash, identity_hex: row.identity_hex, revision: row.revision, active: row.active, metadata: row.metadata }.validate(&self.store)
            }).transpose()?;
            if owner.as_ref().is_some_and(|row| !row.is_active()) { return Err(RegistryError::StaleRevision.into()); }
            Ok(owner)
        }).await
    }

    pub async fn transfer_domain(
        &self,
        host: &str,
        source: &RegistryRevision,
        target: &RegistryRevision,
    ) -> laravel::Result<(RegistryRecord, RegistryRecord)> {
        self.check_revision(source)?;
        self.check_revision(target)?;
        let name = domains::normalize(host)?;
        if source.tenant_id() == target.tenant_id() {
            return Err(RegistryError::DomainConflict.into());
        }
        self.transact(true, async |tx| {
            self.current(tx, source).await?;
            self.current(tx, target).await?;
            let mut from = self.names(tx, source.tenant_id()).await?;
            let mut to = self.names(tx, target.tenant_id()).await?;
            let position = from
                .iter()
                .position(|value| *value == name)
                .ok_or(RegistryError::DomainConflict)?;
            if to.contains(&name) {
                return Err(RegistryError::DomainConflict.into());
            }
            from.remove(position);
            to.push(name);
            if to.len() > 1 {
                to[1..].sort();
            }
            self.clear_domains(tx, source.tenant_id()).await?;
            self.clear_domains(tx, target.tenant_id()).await?;
            self.write_names(tx, source.tenant_id(), &from).await?;
            self.write_names(tx, target.tenant_id(), &to).await?;
            let left = self.change(tx, source, None, false).await?;
            let right = self.change(tx, target, None, false).await?;
            Ok((left, right))
        })
        .await
    }
}

impl TenantRegistry for NativeRegistry {
    type Error = laravel::Error;
    async fn find(&self, id: &TenantId) -> laravel::Result<Option<TenantId>> {
        Ok(self
            .get(id)
            .await?
            .filter(RegistryRecord::is_active)
            .map(|row| row.version.id))
    }
}
