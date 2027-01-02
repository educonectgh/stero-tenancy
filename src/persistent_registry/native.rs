//! Experimental driver-independent **central identity and domain storage**.
//! Only V5 supports the explicit admission experiment. Provider activation
//! and remote reconciliation remain disabled.

use super::{
    MAX_GENERATION_ATTEMPTS, Mutation, RegistryError, RegistryRecord, RegistryRevision,
    TenantIdGenerator, TenantMetadata, TenantMutation, domains, generation, lifecycle,
};
use crate::{
    AuthorityVerifier, TenantId, TenantNamespace, TenantRegistry, audit::Action,
    scope::within_central,
};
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
const LEASE_VERSION: i64 = 2;
const FLEET_VERSION: i64 = 3;
const RECEIPT_VERSION: i64 = 4;
// V4 accepts shadow imports. Never allow those stores to issue grants.
const ADMISSION_VERSION: i64 = 5;

/// Exact protected marker expected by an administrative operation.
/// No format is inferred or upgraded. Only Admission permits runtime grants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub enum StoreFormat {
    Identity = VERSION,
    Leases = LEASE_VERSION,
    Fleet = FLEET_VERSION,
    Receipts = RECEIPT_VERSION,
    Admission = ADMISSION_VERSION,
}

impl StoreFormat {
    /// Initialize only an empty, already migrated central schema. Native DDL
    /// remains an explicit Laravel migration operation and is never run here.
    pub async fn initialize(
        self,
        protection: &NativeProtection,
        authority: &AuthorityVerifier,
        central: &ConnectionConfig,
        tenants: &[ConnectionConfig],
    ) -> laravel::Result<NativeRegistry> {
        let attempt = authority.attempt(Action::Initialize, None, None);
        attempt.finish(
            NativeRegistry::try_initialize(protection, authority, central, tenants, self as i64)
                .await,
        )
    }

    /// Reopen without DDL, adoption or implicit initialization. Never select
    /// this experimental store automatically in the durable runtime.
    pub async fn open(
        self,
        protection: &NativeProtection,
        authority: &AuthorityVerifier,
        central: &ConnectionConfig,
        tenants: &[ConnectionConfig],
    ) -> laravel::Result<NativeRegistry> {
        let attempt = authority.attempt(Action::Open, None, None);
        attempt.finish(
            NativeRegistry::try_open(protection, authority, central, tenants, self as i64).await,
        )
    }
}

mod application;
mod fleet;
mod leases;
#[cfg(feature = "sqlite")]
mod migration;
mod protection;
mod receipts;
#[cfg(test)]
mod fixture {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/native_writer.rs"
    ));
}
pub use fleet::{NativePending, NativePendingState};
#[cfg(feature = "sqlite")]
pub use migration::{LegacyImportError, LegacyImportPreview};
pub use protection::{IntegrityIncident, NativeProtection};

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
    application: bool,
    authority: AuthorityVerifier,
    connection: Connection,
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    owner_login: Option<String>,
    file: Option<std::fs::File>,
    store: String,
    protection: NativeProtection,
    epoch: String,
    observed_serial: AtomicI64,
    integrity_failed: AtomicBool,
    version: i64,
    pub(super) observer: Option<lifecycle::Observer>,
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

async fn marker(tx: &mut Transaction<'_>, version: i64) -> laravel::Result<Marker> {
    read_marker(tx, version, false).await
}

fn registry_uuid(value: &str) -> bool {
    value.parse::<Uuid>().is_ok_and(|uuid| {
        uuid.get_version_num() == 4
            && uuid.get_variant() == uuid::Variant::RFC4122
            && uuid.to_string() == value
    })
}

async fn read_marker(
    tx: &mut Transaction<'_>,
    version: i64,
    lock: bool,
) -> laravel::Result<Marker> {
    let mut markers = tx
        .query(if tx.driver() == Driver::Sqlite {
            // Validate dynamic storage classes before decoding. Keep malformed
            // rows visible even when an extra singleton is present.
            "SELECT CASE WHEN typeof(singleton)='integer' AND typeof(schema_version)='integer' AND typeof(serial)='integer' AND typeof(store_id)='text' THEN singleton ELSE 0 END AS singleton, CAST(store_id AS TEXT) AS store_id, CAST(schema_version AS INTEGER) AS schema_version, CAST(serial AS INTEGER) AS serial FROM tenancy_meta"
        } else if lock {
            // Use the current, locked record even under InnoDB repeatable read.
            "SELECT singleton, store_id, schema_version, serial FROM tenancy_meta FOR UPDATE"
        } else {
            "SELECT singleton, store_id, schema_version, serial FROM tenancy_meta"
        })
        .select_as::<Marker>()
        .await?;
    if markers.len() != 1 {
        return Err(RegistryError::InvalidStore.into());
    }
    let row = markers.pop().ok_or(RegistryError::InvalidStore)?;
    if row.singleton != 1
        || row.schema_version != version
        || row.serial < 0
        || !registry_uuid(&row.store_id)
    {
        return Err(RegistryError::InvalidStore.into());
    }
    Ok(row)
}

const MARKER_COLUMNS: &[(&str, usize)] = &[
    ("singleton", 0),
    ("store_id", 36),
    ("schema_version", 0),
    ("serial", 0),
];

async fn require_shape(
    tx: &mut Transaction<'_>,
    table: &'static str,
    expected: &[(&str, usize)],
) -> laravel::Result<()> {
    let columns = tx.schema().columns(table).await?;
    if columns.len() != expected.len()
        || columns
            .into_iter()
            .zip(expected)
            .any(|(col, &(name, size))| {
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
    Ok(())
}

// A feature can be absent. Partial groups and views must never pass as disabled.
async fn installed_group(tx: &mut Transaction<'_>, tables: &[&str]) -> laravel::Result<bool> {
    let mut count = 0;
    for &table in tables {
        if tx.schema().has_view(table).await? {
            return Err(RegistryError::InvalidStore.into());
        }
        if tx.schema().has_table(table).await? {
            count += 1;
        }
    }
    if count != 0 && count != tables.len() {
        return Err(RegistryError::InvalidStore.into());
    }
    Ok(count != 0)
}

async fn verify_runtime(
    tx: &mut Transaction<'_>,
    version: i64,
    enrolling: bool,
) -> laravel::Result<()> {
    macro_rules! check {
        ($table:literal, [$($column:literal),+], [$($key:literal),*]) => {{
            if version >= ADMISSION_VERSION {
                let columns = tx.schema().columns($table).await?;
                let key: &[&str] = &[$($key),*];
                let indexes = tx.schema().indexes($table).await?;
                if columns.iter().map(|c| c.name.as_str()).ne([$($column),+])
                    || (!key.is_empty() && !indexes.iter().any(|i| i.primary && i.unique && i.columns == key))
                    || ($table == "tenancy_sync_links" && !indexes.iter().any(|i| i.unique && i.columns == ["kind", "identity", "local_id"]))
                {
                    return Err(RegistryError::InvalidStore.into());
                }
            }
            if enrolling && tx.schema().has_table($table).await?
                && tx.query(concat!("SELECT 1 FROM ", $table, " LIMIT 1")).scalar::<i32>().await?.is_some()
            {
                return Err(RegistryError::InvalidStore.into());
            }
        }};
    }
    use crate::queue::replay::runtime::{queue, sync};
    if installed_group(tx, &queue::TABLES).await? {
        check!(
            "tenancy_queue_dispatches",
            [
                "dispatch",
                "native_job",
                "attempt",
                "receipt",
                "expires",
                "state"
            ],
            ["dispatch"]
        );
        check!(
            "tenancy_queue_unique",
            ["fingerprint", "dispatch", "expires"],
            ["fingerprint"]
        );
        check!(
            "tenancy_queue_steps",
            ["dispatch", "step"],
            ["dispatch", "step"]
        );
    }
    if installed_group(tx, &sync::TABLES).await? {
        check!(
            "tenancy_sync_master",
            ["kind", "global_id", "version", "state", "fields"],
            ["kind", "global_id"]
        );
        check!(
            "tenancy_sync_links",
            [
                "kind",
                "global_id",
                "identity",
                "revision",
                "local_id",
                "attached",
                "applied",
                "detach_version"
            ],
            ["kind", "global_id", "identity"]
        );
        check!(
            "tenancy_sync_events",
            ["kind", "global_id", "version", "source", "action"],
            ["kind", "global_id", "version"]
        );
        check!(
            "tenancy_sync_claims",
            ["kind", "global_id", "identity", "revision", "version"],
            ["kind", "global_id", "identity"]
        );
        check!(
            "tenancy_sync_failures",
            [
                "kind",
                "global_id",
                "identity",
                "version",
                "phase",
                "evidence"
            ],
            []
        );
    }
    Ok(())
}

// Check the shape before writing the initialization marker. An older
// published 0002 template lacks domain_order; never partially initialize
// that layout or silently overwrite the application's migration files.
async fn verify_columns(tx: &mut Transaction<'_>, version: i64) -> laravel::Result<()> {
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
    if !tx.schema().has_table("tenancy_meta").await? {
        return Err(RegistryError::InvalidStore.into());
    }
    let mut tables = vec![
        ("tenancy_meta", "singleton"),
        ("tenancy_revisions", "identity_hash"),
        ("tenancy_domain_order", "domain"),
    ];
    if version >= LEASE_VERSION {
        tables.push(("tenancy_native_leases", "lease_id"));
    }
    if version >= FLEET_VERSION {
        tables.push(("tenancy_native_pending", "identity_hash"));
        tables.push(("tenancy_native_maintenance", "identity_hash"));
    }
    if version >= RECEIPT_VERSION {
        tables.push(("tenancy_native_receipts", "operation_id"));
    }
    for (table, primary) in tables {
        let expected: &[(&str, usize)] = match table {
            "tenancy_meta" => MARKER_COLUMNS,
            "tenancy_domain_order" => {
                &[("domain", 253), ("identity_hash", 64), ("domain_order", 0)]
            }
            "tenancy_native_leases" => &[
                ("lease_id", 36),
                ("identity_hash", 64),
                ("revision", 0),
                ("kind", 0),
                ("parent", 36),
            ],
            "tenancy_native_pending" => &[
                ("identity_hash", 64),
                ("identity_hex", 1),
                ("request_id", 36),
                ("binding", 64),
                ("profile", 1),
                ("revision", 0),
                ("stage", 0),
            ],
            "tenancy_native_maintenance" => &[("identity_hash", 64), ("enabled", 0)],
            "tenancy_native_receipts" => &[
                ("operation_id", 36),
                ("identity_hash", 64),
                ("identity_hex", 1),
                ("revision", 0),
                ("operation", 0),
                ("outcome", 0),
                ("evidence", 0),
            ],
            _ => &[
                ("identity_hash", 64),
                ("identity_hex", 1),
                ("revision", 0),
                ("active", 0),
                ("metadata", 1),
            ],
        };
        require_shape(tx, table, expected).await?;
        let indexes = tx.schema().indexes(table).await?;
        if indexes.iter().filter(|index| index.unique).count()
            != if table == "tenancy_domain_order" || table == "tenancy_native_pending" {
                2
            } else {
                1
            }
            || !indexes
                .iter()
                .any(|index| index.primary && index.unique && index.columns == [primary])
            || (table == "tenancy_domain_order"
                && !indexes.iter().any(|index| {
                    index.unique && index.columns == ["identity_hash", "domain_order"]
                }))
        {
            return Err(RegistryError::InvalidStore.into());
        }
        if table == "tenancy_native_pending"
            && !indexes
                .iter()
                .any(|index| index.unique && index.columns == ["request_id"])
        {
            return Err(RegistryError::InvalidStore.into());
        }
    }
    let mut keys = tx.schema().foreign_keys("tenancy_domain_order").await?;
    use laravel::db::schema::ReferentialAction::{NoAction, Restrict};
    if let Some(i) = keys.iter().position(|k| {
        k.columns == ["domain"] && k.foreign_table == "domains" && k.foreign_columns == ["domain"]
    }) {
        let fk = keys.remove(i);
        if !matches!(fk.on_delete, NoAction | Restrict)
            || !matches!(fk.on_update, NoAction | Restrict)
            || !tx.schema().foreign_keys("domains").await?.iter().any(|k| {
                k.columns == ["tenant_id"]
                    && k.foreign_table == "tenants"
                    && k.foreign_columns == ["id"]
            })
        {
            return Err(RegistryError::InvalidStore.into());
        }
    } else if tx.schema().has_table("domains").await? || tx.schema().has_table("tenants").await? {
        return Err(RegistryError::InvalidStore.into());
    }
    if keys.len() != 1
        || !matches!(keys[0].on_delete, NoAction | Restrict)
        || !matches!(keys[0].on_update, NoAction | Restrict)
        || !tx.schema().foreign_keys("tenancy_meta").await?.is_empty()
        || !tx
            .schema()
            .foreign_keys("tenancy_revisions")
            .await?
            .is_empty()
        || keys[0].columns != ["identity_hash"]
        || keys[0].foreign_table != "tenancy_revisions"
        || keys[0].foreign_columns != ["identity_hash"]
    {
        return Err(RegistryError::InvalidStore.into());
    }
    if version >= LEASE_VERSION {
        let keys = tx.schema().foreign_keys("tenancy_native_leases").await?;
        if keys.len() != 1
            || !matches!(keys[0].on_delete, NoAction | Restrict)
            || !matches!(keys[0].on_update, NoAction | Restrict)
            || keys[0].columns != ["identity_hash"]
            || keys[0].foreign_table != "tenancy_revisions"
            || keys[0].foreign_columns != ["identity_hash"]
        {
            return Err(RegistryError::InvalidStore.into());
        }
        leases::verify_schema(tx).await?;
    }
    if version >= FLEET_VERSION {
        fleet::verify_schema(tx).await?;
    }
    if version >= RECEIPT_VERSION {
        receipts::verify_schema(tx).await?;
    }
    let valid = match tx.driver() {
        Driver::Sqlite => {
            tx.query("PRAGMA foreign_keys").scalar::<i64>().await? == Some(1)
            && tx.query("SELECT COUNT(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name IN ('tenancy_meta','tenancy_revisions','tenancy_domain_order')").scalar::<i64>().await? == Some(0)
            && tx.query("SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name IN ('tenancy_meta','tenancy_revisions','tenancy_domain_order') AND lower(sql) NOT LIKE '%check%' AND lower(sql) NOT LIKE '%collate%' AND lower(sql) NOT LIKE '%generated%' AND lower(sql) NOT LIKE '%conflict%'").scalar::<i64>().await? == Some(3)
        }
        Driver::Postgres => tx.query("SELECT count(*) FROM pg_catalog.pg_class c
            WHERE c.relnamespace='public'::regnamespace AND c.relname IN ('tenancy_meta','tenancy_revisions','tenancy_domain_order')
            AND c.relkind='r' AND NOT c.relispartition AND NOT c.relrowsecurity AND c.relowner=current_user::regrole
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_trigger WHERE tgrelid=c.oid AND NOT tgisinternal)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_constraint WHERE conrelid=c.oid AND (contype='c' OR NOT convalidated OR condeferrable))
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid=c.oid AND attgenerated<>'')
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_inherits WHERE inhrelid=c.oid OR inhparent=c.oid)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_rewrite WHERE ev_class=c.oid)").scalar::<i64>().await? == Some(3),
        Driver::MySql | Driver::MariaDb => {
            crate::provider::central::require_trigger_visibility(tx).await?;
            tx.query("SELECT COUNT(*) FROM information_schema.tables t WHERE t.table_schema = DATABASE()
                AND t.table_name IN ('tenancy_meta','tenancy_revisions','tenancy_domain_order')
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
    // A driver timeout during a projection is not proof of corruption.
    tx.query("SELECT singleton, store_id, schema_version, serial FROM tenancy_meta WHERE 1 = 0")
        .select_as::<Marker>()
        .await?;
    tx.query(
        "SELECT identity_hash, identity_hex, revision, active, metadata FROM tenancy_revisions WHERE 1 = 0",
    )
    .select_as::<Row>()
    .await?;
    tx.query("SELECT domain, identity_hash, domain_order FROM tenancy_domain_order WHERE 1 = 0")
        .select_as::<DomainRow>()
        .await?;
    Ok(())
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
fn server_login(config: &ConnectionConfig) -> Option<&str> {
    use laravel::config::database::Source;
    match &config.source {
        #[cfg(feature = "postgres")]
        Source::Postgres(options) => Some(&options.username),
        #[cfg(feature = "mysql")]
        Source::MySql(options) | Source::MariaDb(options) => Some(&options.username),
        _ => None,
    }
}

impl NativeRegistry {
    pub(crate) fn matches_binding(
        &self,
        directory: &std::path::Path,
        central: &ConnectionConfig,
    ) -> laravel::Result<bool> {
        self.protection
            .matches_binding(directory, self.connection.configuration(), central)
    }
    pub(crate) fn register_worker(&self) -> laravel::Result<()> {
        self.admission_verifier()?.require_central()?;
        super::recovery::register_worker(&self.protection.worker_guard(&self.store)?, &self.store)
    }

    pub(super) fn lock_stopped_workers(&self) -> laravel::Result<std::fs::File> {
        self.admission_verifier()?.require_central()?;
        super::recovery::lock_stopped_workers(
            &self.protection.worker_guard(&self.store)?,
            &self.store,
        )
    }

    // Recovery accepts a current active or retired observation, not the
    // potentially stale revision stored in the unresolved delivery.
    pub(super) async fn require_sync_review_target(
        &self,
        tx: &mut Transaction<'_>,
        expected: &RegistryRevision,
        reviewing: bool,
    ) -> laravel::Result<()> {
        self.check_revision(expected)?;
        let row = self
            .read(tx, expected.tenant_id())
            .await?
            .ok_or(RegistryError::StaleRevision)?;
        if row.revision() != expected {
            return Err(RegistryError::StaleRevision.into());
        }
        if reviewing {
            self.require_drained(tx, expected).await?;
            self.require_no_unresolved_receipt(tx, &row).await?;
        }
        Ok(())
    }

    pub(crate) fn store_id(&self) -> &str {
        &self.store
    }

    // Catalogs can be constructed after enrollment. Check both identities
    // without retaining the installer password or reopening a SQLite file.
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    pub(crate) fn require_separate_server(&self, tenant: &ConnectionConfig) -> laravel::Result<()> {
        let Some(owner) = &self.owner_login else {
            return Ok(());
        };
        let writer = self.connection.configuration();
        crate::provider::central::registry_target(writer, std::slice::from_ref(tenant))?;
        if server_login(tenant).is_none_or(|login| login.eq_ignore_ascii_case(owner)) {
            return Err(RegistryError::InvalidStore.into());
        }
        Ok(())
    }

    pub(crate) fn admission_verifier(&self) -> laravel::Result<&AuthorityVerifier> {
        if self.version != ADMISSION_VERSION {
            return Err(RegistryError::InvalidStore.into());
        }
        Ok(&self.authority)
    }

    #[cfg(feature = "sqlite")]
    pub(crate) fn is_registry_file(&self, path: &std::path::Path) -> laravel::Result<bool> {
        let Some(file) = &self.file else {
            return Ok(false);
        };
        Ok(same_file::Handle::from_file(file.try_clone()?)? == same_file::Handle::from_path(path)?)
    }

    pub(crate) async fn check_fresh(
        central: &ConnectionConfig,
        tenants: &[ConnectionConfig],
    ) -> laravel::Result<()> {
        use crate::provider::central::InstallError;
        let (connection, file) = connect(central, tenants)?;
        connection
            .transaction(async |tx| {
                crate::provider::central::verify_target(
                    tx,
                    connection.configuration(),
                    file.as_ref(),
                )
                .await?;
                for table in [
                    "tenancy_meta",
                    "tenancy_revisions",
                    "tenancy_domain_order",
                    "tenancy_native_leases",
                    "tenancy_native_pending",
                    "tenancy_native_maintenance",
                    "tenancy_native_receipts",
                ] {
                    if !tx.schema().has_table(table).await? {
                        return Err(InstallError::Migrations.into());
                    }
                }
                Self::require_fresh(tx, ADMISSION_VERSION).await
            })
            .await
    }

    async fn require_fresh(tx: &mut Transaction<'_>, version: i64) -> laravel::Result<()> {
        verify_columns(tx, version).await?;
        verify_runtime(tx, version, true).await?;
        // Lower-version enrollment must not ignore data in later tables.
        for (minimum, name, sql) in [
            (
                LEASE_VERSION,
                "tenancy_native_leases",
                "SELECT COUNT(*) FROM tenancy_native_leases",
            ),
            (
                FLEET_VERSION,
                "tenancy_native_pending",
                "SELECT COUNT(*) FROM tenancy_native_pending",
            ),
            (
                FLEET_VERSION,
                "tenancy_native_maintenance",
                "SELECT COUNT(*) FROM tenancy_native_maintenance",
            ),
            (
                RECEIPT_VERSION,
                "tenancy_native_receipts",
                "SELECT COUNT(*) FROM tenancy_native_receipts",
            ),
        ] {
            if version < minimum
                && tx.schema().has_table(name).await?
                && tx.query(sql).scalar::<i64>().await? != Some(0)
            {
                return Err(RegistryError::InvalidStore.into());
            }
        }
        for sql in [
            "SELECT COUNT(*) FROM tenancy_meta",
            "SELECT COUNT(*) FROM tenancy_revisions",
            "SELECT COUNT(*) FROM tenancy_domain_order",
        ] {
            if tx.query(sql).scalar::<i64>().await? != Some(0) {
                return Err(RegistryError::InvalidStore.into());
            }
        }
        if version >= LEASE_VERSION
            && tx
                .query("SELECT COUNT(*) FROM tenancy_native_leases")
                .scalar::<i64>()
                .await?
                != Some(0)
        {
            return Err(RegistryError::InvalidStore.into());
        }
        if version >= FLEET_VERSION {
            fleet::require_empty(tx).await?;
        }
        if version >= RECEIPT_VERSION
            && tx
                .query("SELECT COUNT(*) FROM tenancy_native_receipts")
                .scalar::<i64>()
                .await?
                != Some(0)
        {
            return Err(RegistryError::InvalidStore.into());
        }
        Ok(())
    }

    async fn try_initialize(
        protection: &NativeProtection,
        authority: &AuthorityVerifier,
        central: &ConnectionConfig,
        tenants: &[ConnectionConfig],
        version: i64,
    ) -> laravel::Result<Self> {
        authority.require_central()?;
        let (connection, file) = connect(central, tenants)?;
        protection.runtime(central)?;
        let mut slot = protection.lock().await?;
        let store = generation::new_registry_id()?;
        let (epoch, application) = within_central(authority, async {
            Box::pin(connection.transaction(async |tx| {
                crate::provider::central::verify_target(tx,connection.configuration(),file.as_ref()).await?;
                Self::require_fresh(tx, version).await?;
                if connection.driver() != Driver::Sqlite {
                    Self::writer(protection, central, tenants).await?;
                }
                authority.require_central()?;
                let epoch = slot.enroll(central, &store, version)?;
                tx.query(match tx.driver() {
                Driver::Postgres => "INSERT INTO tenancy_meta(singleton, store_id, schema_version, serial) VALUES (1, $1, $2, 0)",
                _ => "INSERT INTO tenancy_meta(singleton, store_id, schema_version, serial) VALUES (1, ?, ?, 0)",
            })
                    .bind(store.as_str()).bind(version).statement().await?;
                let marker = marker(tx,version).await?;
                if marker.store_id != store || marker.serial != 0 {
                    return Err(RegistryError::InvalidStore.into());
                }
                authority.require_central()?;
                Ok((epoch, application::enabled(tx).await?))
            })).await
        }).await??;
        slot.confirm()?;
        let (connection, file) = Self::writer(protection, central, tenants).await?;
        authority.require_central()?;
        Ok(Self {
            application,
            protection: protection.clone(),
            #[cfg(any(feature = "postgres", feature = "mysql"))]
            owner_login: server_login(central).map(str::to_owned),
            epoch,
            authority: authority.clone(),
            connection,
            file,
            store,
            observed_serial: AtomicI64::new(0),
            integrity_failed: AtomicBool::new(false),
            version,
            observer: None,
        })
    }

    async fn writer(
        protection: &NativeProtection,
        central: &ConnectionConfig,
        tenants: &[ConnectionConfig],
    ) -> laravel::Result<(Connection, Option<std::fs::File>)> {
        let (db, file) = connect(protection.runtime(central)?, tenants)?;
        db.transaction(async |tx| {
            crate::provider::central::verify_target(tx, db.configuration(), file.as_ref()).await?;
            protection::verify_writer(tx).await
        })
        .await?;
        Ok((db, file))
    }

    async fn try_open(
        protection: &NativeProtection,
        authority: &AuthorityVerifier,
        central: &ConnectionConfig,
        tenants: &[ConnectionConfig],
        version: i64,
    ) -> laravel::Result<Self> {
        authority.require_central()?;
        let (connection, file) = connect(central, tenants)?;
        let mut slot = protection.lock().await?;
        let expected = slot.ready(central, version)?.clone();
        let (marker, application) = within_central(authority, async {
            Box::pin(connection.transaction(async |tx| {
                crate::provider::central::verify_target(
                    tx,
                    connection.configuration(),
                    file.as_ref(),
                )
                .await?;
                let check: laravel::Result<(Marker, bool)> = async {
                    verify_columns(tx, version).await?;
                    verify_runtime(tx, version, false).await?;
                    let marker = marker(tx, version).await?;
                    if marker.store_id != expected.store_id
                        || Some(marker.serial) != expected.confirmed
                    {
                        return Err(RegistryError::InvalidStore.into());
                    }
                    authority.require_central()?;
                    Ok((marker, application::enabled(tx).await?))
                }
                .await;
                // Persist a definitive violation before awaiting rollback.
                if let Err(error) = &check
                    && error.downcast_ref::<RegistryError>() == Some(&RegistryError::InvalidStore)
                {
                    slot.quarantine()?;
                }
                check
            }))
            .await
        })
        .await??;
        let (connection, file) = Self::writer(protection, central, tenants).await?;
        authority.require_central()?;
        Ok(Self {
            application,
            protection: protection.clone(),
            #[cfg(any(feature = "postgres", feature = "mysql"))]
            owner_login: server_login(central).map(str::to_owned),
            epoch: expected.epoch,
            authority: authority.clone(),
            connection,
            file,
            store: marker.store_id,
            observed_serial: AtomicI64::new(marker.serial),
            integrity_failed: AtomicBool::new(false),
            version,
            observer: None,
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

    // Persist the incident before the framework awaits rollback. Cancelling
    // the caller during rollback must not let another worker resume.
    fn block_store(&self, slot: &mut protection::Locked, error: RegistryError) -> laravel::Error {
        let cause = self.reject_integrity(error);
        match slot.quarantine() {
            Ok(()) => cause,
            Err(io) => io,
        }
    }

    async fn checked_marker(
        &self,
        slot: &mut protection::Locked,
        tx: &mut Transaction<'_>,
        lock: bool,
    ) -> laravel::Result<Marker> {
        let row = match read_marker(tx, self.version, lock).await {
            Ok(row) => row,
            Err(error) => {
                if error.downcast_ref::<RegistryError>() == Some(&RegistryError::InvalidStore) {
                    self.integrity_failed.store(true, Ordering::Release);
                    slot.quarantine()?;
                }
                // Do not permanently quarantine on an ordinary I/O error
                // such as a transient lock timeout, but deny this operation.
                return Err(error);
            }
        };
        if row.store_id != self.store {
            return Err(self.block_store(slot, RegistryError::ForeignStore));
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

    pub(crate) async fn transact<T>(
        &self,
        write: bool,
        operation: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        self.authority.require_central()?;
        within_central(
            &self.authority,
            Box::pin(self.guarded_transaction(write, async |tx| {
                let value = operation(tx).await?;
                self.authority.require_central()?;
                Ok(value)
            })),
        )
        .await?
    }

    async fn transact_mutations<T>(
        &self,
        operation: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<(T, Vec<Mutation>)>,
    ) -> laravel::Result<T> {
        let (committed, mut delivery) = tokio::sync::oneshot::channel();
        let (result, events) = self
            .transact(true, async |tx| {
                let (result, events) = operation(tx).await?;
                if !events.is_empty() && laravel::context::Context::current().is_some() {
                    tx.after_commit(move || async move {
                        // Retain Laravel's post-commit context without the active transaction.
                        let _ = committed.send(laravel::context::Context::current());
                        Ok(())
                    })
                    .await?;
                }
                Ok((result, events))
            })
            .await?;
        // The protected transaction has confirmed its journal and released its lock.
        if let Ok(Some(context)) = delivery.try_recv() {
            context.scope(lifecycle::dispatch_after(events)).await;
        }
        Ok(result)
    }

    async fn guarded_transaction<T>(
        &self,
        write: bool,
        operation: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        self.require_integrity()?;
        // One lock order across processes: external journal, then SQL marker.
        // Never advance the journal on a domain error or an uncommitted write.
        let mut slot = self.protection.lock().await?;
        let anchor = slot.ready(self.connection.configuration(), self.version)?;
        if anchor.epoch != self.epoch || anchor.store_id != self.store {
            return Err(self.reject_integrity(RegistryError::InvalidStore));
        }
        let confirmed = anchor.confirmed;
        let floor = self.observed_serial.load(Ordering::Acquire);
        let (result, serial) = self
            .connection
            .transaction(async |tx| {
                crate::provider::central::verify_target(
                    tx,
                    self.connection.configuration(),
                    self.file.as_ref(),
                )
                .await?;
                self.require_integrity()?;
                if !tx.schema().has_table("tenancy_meta").await? {
                    return Err(self.block_store(&mut slot, RegistryError::InvalidStore));
                }
                if let Err(error) = require_shape(tx, "tenancy_meta", MARKER_COLUMNS).await {
                    if error.downcast_ref::<RegistryError>() == Some(&RegistryError::InvalidStore) {
                        return Err(self.block_store(&mut slot, RegistryError::InvalidStore));
                    }
                    return Err(error);
                }
                protection::verify_writer(tx).await?;
                if write && tx.driver() == Driver::Sqlite {
                    // Reserve SQLite's writer without firing row triggers.
                    tx.query("UPDATE tenancy_meta SET serial = serial WHERE 1 = 0")
                        .update()
                        .await?;
                }
                let before = self.checked_marker(&mut slot, tx, write).await?.serial;
                if before < floor || confirmed != Some(before) {
                    return Err(self.block_store(&mut slot, RegistryError::InvalidStore));
                }
                let expected = if write {
                    let next = before
                        .checked_add(1)
                        .ok_or_else(|| self.block_store(&mut slot, RegistryError::InvalidStore))?;
                    let count = tx
                        .query("UPDATE tenancy_meta SET serial = serial + 1 WHERE singleton = 1")
                        .update()
                        .await?;
                    if count != 1 || self.checked_marker(&mut slot, tx, write).await?.serial != next
                    {
                        return Err(self.block_store(&mut slot, RegistryError::InvalidStore));
                    }
                    next
                } else {
                    before
                };
                let result = operation(tx).await?;
                let after = self.checked_marker(&mut slot, tx, write).await?.serial;
                if after != expected {
                    return Err(self.block_store(&mut slot, RegistryError::InvalidStore));
                }
                self.require_integrity()?;
                // Durable intent precedes COMMIT. A lost acknowledgement,
                // cancellation or process exit leaves the slot pending.
                if write {
                    slot.reserve(after)?;
                }
                Ok((result, after))
            })
            .await?;
        if write {
            slot.confirm()?;
        }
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
                Driver::Postgres => "SELECT identity_hash, identity_hex, revision, active, metadata FROM tenancy_revisions WHERE identity_hash = $1",
                _ => "SELECT identity_hash, identity_hex, revision, active, metadata FROM tenancy_revisions WHERE identity_hash = ?",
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
        let attempt = self.authority.attempt(Action::Create, Some(id), None);
        attempt.finish(self.try_create(id, metadata).await)
    }

    async fn try_create(
        &self,
        id: &TenantId,
        metadata: &TenantMetadata,
    ) -> laravel::Result<RegistryRecord> {
        let (committed, mut delivery) = tokio::sync::oneshot::channel();
        let record = self
            .transact(true, async |tx| {
                if self.read(tx, id).await?.is_some() {
                    return Err(RegistryError::DuplicateIdentity.into());
                }
                if self.version >= FLEET_VERSION && self.pending_by_id(tx, id).await?.is_some() {
                    return Err(RegistryError::DuplicateIdentity.into());
                }
                lifecycle::creating(id).await?;
                let record = self.insert_tenant(tx, id, metadata).await?;
                if laravel::context::Context::current().is_some() {
                    tx.after_commit(move || async move {
                        // Capture Laravel's post-commit context, which has no active transaction.
                        let _ = committed.send(laravel::context::Context::current());
                        Ok(())
                    })
                    .await?;
                }
                Ok(record)
            })
            .await?;
        // Deliver after the protected transaction has confirmed its journal and
        // released the registry lock, so listeners can read the committed record.
        if let Ok(Some(context)) = delivery.try_recv() {
            context
                .scope(lifecycle::created(record.tenant_id().clone()))
                .await;
        }
        Ok(record)
    }

    async fn insert_tenant(
        &self,
        tx: &mut Transaction<'_>,
        id: &TenantId,
        metadata: &TenantMetadata,
    ) -> laravel::Result<RegistryRecord> {
        lifecycle::notify(
            self.observer.as_ref(),
            tx,
            vec![Mutation::Tenant {
                tenant: id.clone(),
                revision: 1,
                kind: TenantMutation::Created,
            }],
        )
        .await?;
        if self.application {
            application::enroll(tx, id).await?;
        }
        tx.query(match tx.driver() {
                Driver::Postgres => "INSERT INTO tenancy_revisions(identity_hash, identity_hex, revision, active, metadata) VALUES ($1, $2, 1, 1, $3)",
                _ => "INSERT INTO tenancy_revisions(identity_hash, identity_hex, revision, active, metadata) VALUES (?, ?, 1, 1, ?)",
            })
                .bind(key(id)).bind(hex(&id.canonical_bytes())).bind(metadata.encode()?).statement().await?;
        let record = self
            .read(tx, id)
            .await?
            .ok_or(RegistryError::CorruptRecord)?;
        if !record.is_active() || record.revision().number() != 1 || record.metadata() != metadata {
            return Err(RegistryError::CorruptRecord.into());
        }
        Ok(record)
    }

    pub async fn create_generated<G: TenantIdGenerator>(
        &self,
        generator: &G,
        namespace: Option<&TenantNamespace>,
        metadata: &TenantMetadata,
        attempts: u8,
    ) -> laravel::Result<RegistryRecord> {
        let attempt = self.authority.attempt(Action::Generate, None, None);
        attempt.finish(
            self.try_create_generated(generator, namespace, metadata, attempts)
                .await,
        )
    }

    async fn try_create_generated<G: TenantIdGenerator>(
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
            let rows = tx
                .query(
                    "SELECT identity_hash, identity_hex, revision, active, metadata FROM tenancy_revisions",
                )
                .select_as::<Row>()
                .await?;
            let mut ids = HashSet::new();
            let mut records = Vec::with_capacity(rows.len());
            for row in rows {
                let record = row.validate(&self.store)?;
                if !ids.insert(record.tenant_id().clone()) {
                    return Err(RegistryError::CorruptRecord.into());
                }
                records.push(record);
            }
            records.sort_by_cached_key(|record| record.tenant_id().canonical_bytes());
            Ok(records)
        })
        .await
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
        if self.version >= RECEIPT_VERSION {
            self.require_no_unresolved_receipt(tx, &record).await?;
        }
        if expected.number() == i64::MAX {
            return Err(RegistryError::RevisionExhausted.into());
        }
        let updated = tx.query(match tx.driver() {
                Driver::Postgres => "UPDATE tenancy_revisions SET revision = revision + 1, active = $1, metadata = $2 WHERE identity_hash = $3 AND revision = $4 AND active = 1",
                _ => "UPDATE tenancy_revisions SET revision = revision + 1, active = ?, metadata = ? WHERE identity_hash = ? AND revision = ? AND active = 1",
            })
            .bind(if retire {0i64} else {1i64}).bind(metadata.unwrap_or(record.metadata()).encode()?)
            .bind(key(expected.tenant_id())).bind(expected.number()).update().await?;
        if updated != 1 {
            return Err(RegistryError::StaleRevision.into());
        }
        if retire {
            self.clear_domains(tx, expected.tenant_id()).await?;
            if self.version >= FLEET_VERSION {
                self.clear_maintenance(tx, expected.tenant_id()).await?;
            }
        }
        let updated = self
            .read(tx, expected.tenant_id())
            .await?
            .ok_or(RegistryError::CorruptRecord)?;
        if updated.revision().number() != expected.number() + 1
            || updated.is_active() == retire
            || updated.metadata() != metadata.unwrap_or(record.metadata())
        {
            return Err(RegistryError::CorruptRecord.into());
        }
        Ok(updated)
    }

    async fn mutate(
        &self,
        expected: &RegistryRevision,
        kind: TenantMutation,
        metadata: Option<&TenantMetadata>,
    ) -> laravel::Result<RegistryRecord> {
        self.check_revision(expected)?;
        self.transact_mutations(async |tx| {
            self.current(tx, expected).await?;
            let revision = expected
                .number()
                .checked_add(1)
                .ok_or(RegistryError::RevisionExhausted)?;
            let retire = kind == TenantMutation::Retired;
            let tenant = expected.tenant_id();
            let mut events = vec![Mutation::Tenant {
                tenant: tenant.clone(),
                revision,
                kind,
            }];
            if retire {
                let previous = self.names(tx, tenant).await?;
                events.extend(lifecycle::diff(&[(tenant, &previous, &[])]));
            }
            lifecycle::prepare(self.observer.as_ref(), tx, &events).await?;
            let record = self.change(tx, expected, metadata, retire).await?;
            Ok((record, events))
        })
        .await
    }

    pub async fn replace_metadata(
        &self,
        expected: &RegistryRevision,
        metadata: &TenantMetadata,
    ) -> laravel::Result<RegistryRecord> {
        let attempt = self
            .authority
            .attempt(Action::Metadata, Some(expected.tenant_id()), None);
        attempt.finish(
            self.mutate(expected, TenantMutation::MetadataChanged, Some(metadata))
                .await,
        )
    }

    pub async fn rotate(&self, expected: &RegistryRevision) -> laravel::Result<RegistryRecord> {
        let attempt = self
            .authority
            .attempt(Action::Rotate, Some(expected.tenant_id()), None);
        attempt.finish(self.mutate(expected, TenantMutation::Rotated, None).await)
    }

    pub async fn retire(&self, expected: &RegistryRevision) -> laravel::Result<RegistryRecord> {
        let attempt = self
            .authority
            .attempt(Action::Retire, Some(expected.tenant_id()), None);
        attempt.finish(self.mutate(expected, TenantMutation::Retired, None).await)
    }

    /// Retire a tenant for an application-managed, retryable retention review.
    /// On retry, accept only the tombstone immediately following this revision
    /// in this store. Schedule idempotently using the returned revision.
    pub async fn retire_for_review(
        &self,
        expected: &RegistryRevision,
    ) -> laravel::Result<RegistryRecord> {
        match self.retire(expected).await {
            Err(error)
                if error.downcast_ref::<RegistryError>() == Some(&RegistryError::StaleRevision) =>
            {
                self.check_revision(expected)?;
                self.get(expected.tenant_id())
                    .await?
                    .filter(|record| {
                        !record.is_active()
                            && Some(record.revision().number()) == expected.number().checked_add(1)
                    })
                    .ok_or(error)
            }
            result => result,
        }
    }

    async fn clear_domains(&self, tx: &mut Transaction<'_>, id: &TenantId) -> laravel::Result<()> {
        tx.query(match tx.driver() {
            Driver::Postgres => "DELETE FROM tenancy_domain_order WHERE identity_hash = $1",
            _ => "DELETE FROM tenancy_domain_order WHERE identity_hash = ?",
        })
        .bind(key(id))
        .delete()
        .await?;
        Ok(())
    }

    async fn names(&self, tx: &mut Transaction<'_>, id: &TenantId) -> laravel::Result<Vec<String>> {
        let identity = key(id);
        let rows = tx.query(match tx.driver() {
                Driver::Postgres => "SELECT domain, identity_hash, domain_order FROM tenancy_domain_order WHERE identity_hash = $1 ORDER BY domain_order",
                _ => "SELECT domain, identity_hash, domain_order FROM tenancy_domain_order WHERE identity_hash = ? ORDER BY domain_order",
            })
            .bind(identity.as_str()).select_as::<DomainRow>().await?;
        let mut domains = Vec::new();
        for (index, row) in rows.into_iter().enumerate() {
            if self.application {
                application::verify(tx, id, &row.domain).await?;
            }
            if row.identity_hash != identity
                || i64::try_from(index).ok() != Some(row.domain_order)
                || domains::normalize(&row.domain)? != row.domain
                || domains.contains(&row.domain)
            {
                return Err(RegistryError::CorruptRecord.into());
            }
            domains.push(row.domain);
        }
        if domains
            .get(1..)
            .is_some_and(|aliases| aliases.windows(2).any(|pair| pair[0] >= pair[1]))
        {
            return Err(RegistryError::CorruptRecord.into());
        }
        Ok(domains)
    }

    // Reserve negative positions while reordering. A retained domain keeps its
    // row (including application data), even when transferred to a new owner.
    async fn reconcile_domains(
        &self,
        tx: &mut Transaction<'_>,
        changes: &[(&TenantId, &[String], &[String])],
    ) -> laravel::Result<()> {
        for &(id, old, _) in changes {
            if old.is_empty() {
                continue;
            }
            tx.query(match tx.driver() {
                Driver::Postgres => {
                    "UPDATE tenancy_domain_order SET domain_order = -1 - domain_order WHERE identity_hash = $1"
                }
                _ => "UPDATE tenancy_domain_order SET domain_order = -1 - domain_order WHERE identity_hash = ?",
            })
            .bind(key(id))
            .update()
            .await?;
        }
        for &(id, _, names) in changes {
            for (index, name) in names.iter().enumerate() {
                let order = i64::try_from(index).map_err(|_| RegistryError::InvalidDomain)?;
                if let Some((owner, _, _)) = changes.iter().find(|(_, old, _)| old.contains(name)) {
                    if *owner != id && self.application {
                        application::transfer(tx, owner, id, name).await?;
                    }
                    let changed = tx.query(match tx.driver() {
                        Driver::Postgres => "UPDATE tenancy_domain_order SET identity_hash = $1, domain_order = $2 WHERE domain = $3 AND identity_hash = $4 AND domain_order < 0",
                        _ => "UPDATE tenancy_domain_order SET identity_hash = ?, domain_order = ? WHERE domain = ? AND identity_hash = ? AND domain_order < 0",
                    }).bind(key(id)).bind(order).bind(name.as_str()).bind(key(owner)).update().await?;
                    if changed != 1 {
                        return Err(RegistryError::CorruptRecord.into());
                    }
                } else {
                    self.insert_domain(tx, id, name, order).await?;
                }
            }
        }
        for &(id, _, _) in changes {
            tx.query(match tx.driver() {
                Driver::Postgres => {
                    "DELETE FROM tenancy_domain_order WHERE identity_hash = $1 AND domain_order < 0"
                }
                _ => {
                    "DELETE FROM tenancy_domain_order WHERE identity_hash = ? AND domain_order < 0"
                }
            })
            .bind(key(id))
            .delete()
            .await?;
        }
        Ok(())
    }

    async fn write_names(
        &self,
        tx: &mut Transaction<'_>,
        id: &TenantId,
        names: &[String],
    ) -> laravel::Result<()> {
        for (index, name) in names.iter().enumerate() {
            self.insert_domain(
                tx,
                id,
                name,
                i64::try_from(index).map_err(|_| RegistryError::InvalidDomain)?,
            )
            .await?;
        }
        Ok(())
    }

    async fn insert_domain(
        &self,
        tx: &mut Transaction<'_>,
        id: &TenantId,
        name: &str,
        order: i64,
    ) -> laravel::Result<()> {
        if tx
            .query(match tx.driver() {
                Driver::Postgres => "SELECT COUNT(*) FROM tenancy_domain_order WHERE domain = $1",
                _ => "SELECT COUNT(*) FROM tenancy_domain_order WHERE domain = ?",
            })
            .bind(name)
            .scalar::<i64>()
            .await?
            != Some(0)
        {
            return Err(RegistryError::DomainConflict.into());
        }
        if self.application {
            application::bind(tx, id, name).await?;
        }
        tx.query(match tx.driver() {
            Driver::Postgres => {
                "INSERT INTO tenancy_domain_order(domain, identity_hash, domain_order) VALUES ($1, $2, $3)"
            }
            _ => "INSERT INTO tenancy_domain_order(domain, identity_hash, domain_order) VALUES (?, ?, ?)",
        })
        .bind(name)
        .bind(key(id))
        .bind(order)
        .statement()
        .await?;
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
        let attempt = self
            .authority
            .attempt(Action::Domains, Some(expected.tenant_id()), None);
        attempt.finish(self.try_replace_domains(expected, hosts).await)
    }

    async fn try_replace_domains(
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
        self.transact_mutations(async |tx| {
            self.current(tx, expected).await?;
            if expected.number() == i64::MAX {
                return Err(RegistryError::RevisionExhausted.into());
            }
            let tenant = expected.tenant_id();
            let old = self.names(tx, tenant).await?;
            let events = lifecycle::diff(&[(tenant, &old, &names)]);
            lifecycle::prepare(self.observer.as_ref(), tx, &events).await?;
            self.reconcile_domains(tx, &[(tenant, &old, &names)])
                .await?;
            let record = self.change(tx, expected, None, false).await?;
            Ok((record, events))
        })
        .await
    }

    pub async fn resolve_domain(&self, host: &str) -> laravel::Result<Option<RegistryRecord>> {
        self.authority.require_central()?;
        let name = domains::normalize(host)?;
        self.transact(false, async |tx| {
            let rows = tx.query(match tx.driver() {
                Driver::Postgres => "SELECT d.domain, r.identity_hash, r.identity_hex, r.revision, r.active, r.metadata FROM tenancy_domain_order d JOIN tenancy_revisions r ON r.identity_hash = d.identity_hash WHERE d.domain = $1",
                _ => "SELECT d.domain, r.identity_hash, r.identity_hex, r.revision, r.active, r.metadata FROM tenancy_domain_order d JOIN tenancy_revisions r ON r.identity_hash = d.identity_hash WHERE d.domain = ?",
            })
                .bind(name.as_str()).select_as::<DomainMatch>().await?;
            if rows.len() > 1 { return Err(RegistryError::DomainConflict.into()); }
            let owner = rows.into_iter().next().map(|row| {
                if row.domain != name { return Err(RegistryError::CorruptRecord.into()); }
                Row { identity_hash: row.identity_hash, identity_hex: row.identity_hex, revision: row.revision, active: row.active, metadata: row.metadata }.validate(&self.store)
            }).transpose()?;
            if let Some(row) = &owner {
                if !row.is_active() { return Err(RegistryError::StaleRevision.into()); }
                if !self.names(tx, row.tenant_id()).await?.contains(&name) {
                    return Err(RegistryError::CorruptRecord.into());
                }
            }
            Ok(owner)
        }).await
    }

    pub async fn transfer_domain(
        &self,
        host: &str,
        source: &RegistryRevision,
        target: &RegistryRevision,
    ) -> laravel::Result<(RegistryRecord, RegistryRecord)> {
        let attempt = self.authority.attempt(
            Action::Transfer,
            Some(source.tenant_id()),
            Some(target.tenant_id()),
        );
        attempt.finish(self.try_transfer_domain(host, source, target).await)
    }

    async fn try_transfer_domain(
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
        self.transact_mutations(async |tx| {
            self.current(tx, source).await?;
            self.current(tx, target).await?;
            if source.number() == i64::MAX || target.number() == i64::MAX {
                return Err(RegistryError::RevisionExhausted.into());
            }
            let mut from = self.names(tx, source.tenant_id()).await?;
            let mut to = self.names(tx, target.tenant_id()).await?;
            let position = from
                .iter()
                .position(|value| *value == name)
                .ok_or(RegistryError::DomainConflict)?;
            if to.contains(&name) {
                return Err(RegistryError::DomainConflict.into());
            }
            let (previous_from, previous_to) = (from.clone(), to.clone());
            from.remove(position);
            to.push(name);
            if to.len() > 1 {
                to[1..].sort();
            }
            let events = lifecycle::diff(&[
                (source.tenant_id(), &previous_from, &from),
                (target.tenant_id(), &previous_to, &to),
            ]);
            lifecycle::prepare(self.observer.as_ref(), tx, &events).await?;
            self.reconcile_domains(
                tx,
                &[
                    (source.tenant_id(), &previous_from, &from),
                    (target.tenant_id(), &previous_to, &to),
                ],
            )
            .await?;
            let left = self.change(tx, source, None, false).await?;
            let right = self.change(tx, target, None, false).await?;
            Ok(((left, right), events))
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
