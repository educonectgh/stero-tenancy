//! Experimental durable central registry using Laravel Rust's native SQLite connection.
//!
//! Revisions and durable leases fence explicitly admitted tenant work. Registry
//! records and revisions alone remain observations, not authorization.

mod contract;
pub(crate) use contract::AdmissionStore;
pub use contract::CentralRegistry;
mod database_events;
pub(crate) use database_events::{
    lock_offline_receipt, reserve_offline_receipt, settle_offline_receipt,
};
mod domains;
pub mod fleet;
mod generation;
pub mod impersonation;
mod leases;
pub mod native;
pub mod sync;
pub(crate) mod urls;
pub use database_events::{
    DatabaseEvent, DatabaseEventError, DatabaseOperation, DatabaseOutcome, Recorded,
    ReviewedOutcome,
};
mod lifecycle;
mod recovery;
pub use leases::DrainStatus;
pub(crate) use leases::Lease;
pub use lifecycle::{DomainOwner, Mutation, Stage, TenantMutation};
pub use recovery::Reconciliation;

use std::{error::Error, fmt, fs::OpenOptions, path::Path};

use laravel::config::database::{ConnectionConfig, Database, SqliteOptions};
use laravel::db::{self, Connection, DatabaseManager, Transaction};
use laravel::str::Uuid;
use serde_json::{Map, Value};

use crate::{AuthorityVerifier, TenantId, TenantNamespace, TenantRegistry, scope::within_central};

pub use generation::{BuiltinIdGenerator, TenantIdGenerator};

const MAX_METADATA_BYTES: usize = 65_536;
const MAX_GENERATION_ATTEMPTS: u8 = 16;
const SCHEMA_VERSION: i64 = 4;

fn now_ms() -> laravel::Result<i64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryError {
    InvalidDomain,
    DomainConflict,
    DuplicateIdentity,
    StaleRevision,
    RevisionExhausted,
    ForeignStore,
    InvalidStore,
    CorruptRecord,
    InvalidMetadata,
    InvalidIdentity,
    InvalidGenerator,
    GenerationUnavailable,
    CollisionLimit,
    DrainPending,
    InvalidLease,
    InvalidReview,
    Maintenance,
    PoolUnavailable,
}

impl fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidDomain => "invalid registry domain",
            Self::DomainConflict => "domain ownership conflict",
            Self::DuplicateIdentity => "tenant identity has already been allocated",
            Self::StaleRevision => "tenant registry revision is inactive or stale",
            Self::RevisionExhausted => "tenant registry revision is exhausted",
            Self::ForeignStore => "tenant registry revision belongs to a different store",
            Self::InvalidStore => "tenant registry schema or store identity is invalid",
            Self::CorruptRecord => "tenant registry record is invalid",
            Self::InvalidMetadata => "tenant metadata is invalid",
            Self::InvalidIdentity => "tenant identity is invalid",
            Self::InvalidGenerator => "tenant identity generator configuration is invalid",
            Self::GenerationUnavailable => "tenant identity generation is unavailable",
            Self::CollisionLimit => "tenant identity generation collision limit exceeded",
            Self::DrainPending => "previous tenant revision has outstanding leases",
            Self::InvalidReview => "reconciliation references must be positive",
            Self::Maintenance => "tenant under maintenance",
            Self::PoolUnavailable => "tenant pool is empty or at capacity",
            Self::InvalidLease => "durable tenant lease is missing or invalid",
        })
    }
}

impl Error for RegistryError {}

/// Application-owned JSON object, separate from registry identity/status/revision.
/// This is not encrypted storage; do not put credentials or secrets here.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct TenantMetadata(Map<String, Value>);

impl fmt::Debug for TenantMetadata {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TenantMetadata")
            .finish_non_exhaustive()
    }
}

impl TenantMetadata {
    /// Validate an application-defined JSON object, including reserved field
    /// names and serialized size. Nested values are application-owned.
    pub fn new(value: Value) -> Result<Self, RegistryError> {
        let Value::Object(properties) = value else {
            return Err(RegistryError::InvalidMetadata);
        };
        const RESERVED: &[&str] = &[
            "id",
            "tenant_id",
            "identity",
            "registry_id",
            "revision",
            "generation",
            "active",
            "status",
            "metadata",
            "primary_domain",
            "domains",
        ];
        if properties.keys().any(|key| {
            RESERVED
                .iter()
                .any(|reserved| key.eq_ignore_ascii_case(reserved))
                || key.starts_with("__")
        }) {
            return Err(RegistryError::InvalidMetadata);
        }
        let metadata = Self(properties);
        metadata.encode()?;
        Ok(metadata)
    }

    /// Parse and validate before any mutation is attempted.
    pub fn parse(json: &str) -> Result<Self, RegistryError> {
        if json.len() > MAX_METADATA_BYTES {
            return Err(RegistryError::InvalidMetadata);
        }
        let value = serde_json::from_str(json).map_err(|_| RegistryError::InvalidMetadata)?;
        Self::new(value)
    }

    pub fn properties(&self) -> &Map<String, Value> {
        &self.0
    }

    fn encode(&self) -> Result<String, RegistryError> {
        let json = serde_json::to_string(&self.0).map_err(|_| RegistryError::InvalidMetadata)?;
        if json.len() > MAX_METADATA_BYTES {
            return Err(RegistryError::InvalidMetadata);
        }
        Ok(json)
    }
}

/// Opaque observation of a particular allocated record in a durable registry.
/// Not a credential; another store with the same tenant ID cannot use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryRevision {
    registry_id: String,
    id: TenantId,
    revision: i64,
}

impl RegistryRevision {
    pub(crate) fn store_id(&self) -> &str {
        &self.registry_id
    }
    pub fn tenant_id(&self) -> &TenantId {
        &self.id
    }

    pub fn number(&self) -> i64 {
        self.revision
    }
}

/// A validated registry row. "Active" is a registry status, not proof that
/// resources have been provisioned or a caller has been authorized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryRecord {
    version: RegistryRevision,
    active: bool,
    metadata: TenantMetadata,
}

impl RegistryRecord {
    pub fn revision(&self) -> &RegistryRevision {
        &self.version
    }

    pub fn tenant_id(&self) -> &TenantId {
        self.version.tenant_id()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn metadata(&self) -> &TenantMetadata {
        &self.metadata
    }
}

/// A dedicated, private SQLite central registry bound to one local authority.
/// Independent processes may open the same registry with separate issuers.
/// Durable lease admissions coordinate independent handles. Local-only grants
/// remain independent and must not be used with durable resource catalogs.
pub struct SqliteRegistry {
    authority: AuthorityVerifier,
    connection: Connection,
    registry_id: String,
    registry_file: same_file::Handle,
    guard: std::path::PathBuf,
    observer: Option<lifecycle::Observer>,
}

#[derive(db::FromRow)]
struct StoreRow {
    registry_id: String,
    schema_version: i64,
}

#[derive(db::FromRow)]
struct StoredRecord {
    identity: Vec<u8>,
    revision: i64,
    active: i64,
    metadata: String,
}

impl StoredRecord {
    fn validate(self, registry_id: &str) -> laravel::Result<RegistryRecord> {
        let id = TenantId::from_canonical_bytes(&self.identity)
            .map_err(|_| RegistryError::CorruptRecord)?;
        let active = match self.active {
            0 => false,
            1 => true,
            _ => return Err(RegistryError::CorruptRecord.into()),
        };
        if self.revision <= 0 {
            return Err(RegistryError::CorruptRecord.into());
        }
        let metadata =
            TenantMetadata::parse(&self.metadata).map_err(|_| RegistryError::CorruptRecord)?;
        Ok(RegistryRecord {
            version: RegistryRevision {
                registry_id: registry_id.to_owned(),
                id,
                revision: self.revision,
            },
            active,
            metadata,
        })
    }
}

impl SqliteRegistry {
    pub(crate) fn store_id(&self) -> &str {
        &self.registry_id
    }
    /// Explicitly initialize a new dedicated file. Never adopt, replace or
    /// migrate an existing path. Run during trusted central bootstrap.
    /// If initialization fails, preserve the file for reconciliation.
    pub async fn create_sqlite(
        authority: &AuthorityVerifier,
        path: impl AsRef<Path>,
    ) -> laravel::Result<Self> {
        let attempt = authority.attempt(crate::audit::Action::Initialize, None, None);
        attempt.finish(Self::try_create_sqlite(authority, path).await)
    }

    async fn try_create_sqlite(
        authority: &AuthorityVerifier,
        path: impl AsRef<Path>,
    ) -> laravel::Result<Self> {
        within_central(authority, async {
            let registry_id = generation::new_registry_id()?;
            OpenOptions::new().write(true).create_new(true).open(path.as_ref())?;
            let connection = private_connection(path.as_ref())?;
            Box::pin(connection.transaction(async |tx| {
                tx.query(
                    "CREATE TABLE tenancy_registry_meta (
                        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                        registry_id TEXT NOT NULL,
                        schema_version INTEGER NOT NULL CHECK (schema_version = 4)
                    )",
                )
                .statement()
                .await?;
                tx.query(
                    "CREATE TABLE tenancy_registry (
                        identity BLOB PRIMARY KEY NOT NULL
                            CHECK (typeof(identity) = 'blob' AND length(identity) BETWEEN 8 AND 399),
                        revision INTEGER NOT NULL
                            CHECK (typeof(revision) = 'integer' AND revision > 0),
                        active INTEGER NOT NULL CHECK (active IN (0, 1)),
                        primary_domain TEXT UNIQUE,
                        metadata TEXT NOT NULL
                            CHECK (length(CAST(metadata AS BLOB)) <= 65536)
                    )",
                )
                .statement()
                .await?;
                domains::install(tx).await?;
                recovery::install(tx).await?;
                tx.query(
                    "CREATE TABLE tenancy_registry_leases (
                        lease_id TEXT PRIMARY KEY NOT NULL,
                        identity BLOB NOT NULL,
                        revision INTEGER NOT NULL CHECK (revision > 0),
                        kind INTEGER NOT NULL CHECK (kind IN (0, 1)),
                        parent TEXT NOT NULL,
                        CHECK ((kind = 0 AND parent = '') OR (kind = 1 AND parent <> ''))
                    )",
                )
                .statement()
                .await?;
                tx.query(
                    "CREATE INDEX tenancy_registry_lease_owner
                     ON tenancy_registry_leases(identity, revision, kind)",
                )
                .statement()
                .await?;
                tx.query("INSERT INTO tenancy_registry_meta VALUES (1, ?, ?)")
                    .bind(registry_id.as_str())
                    .bind(SCHEMA_VERSION)
                    .statement()
                    .await?;
                authority.require_central()?;
                Ok(())
            }))
            .await?;
            Ok(Self {
                authority: authority.clone(),
                guard: recovery::guard(path.as_ref(), &registry_id, true)?,
                connection,
                registry_id,
                observer: None,
                registry_file: same_file::Handle::from_path(path.as_ref())?,
            })
        })
        .await?
    }

    /// Reopen an initialized dedicated file; no implicit schema creation.
    pub async fn open_sqlite(
        authority: &AuthorityVerifier,
        path: impl AsRef<Path>,
    ) -> laravel::Result<Self> {
        let attempt = authority.attempt(crate::audit::Action::Open, None, None);
        attempt.finish(Self::try_open_sqlite(authority, path).await)
    }

    async fn try_open_sqlite(
        authority: &AuthorityVerifier,
        path: impl AsRef<Path>,
    ) -> laravel::Result<Self> {
        within_central(authority, async {
            let connection = private_connection(path.as_ref())?;
            let registry_id = Box::pin(connection.transaction(async |tx| {
                let id = read_store(tx).await?;
                authority.require_central()?;
                Ok(id)
            }))
            .await?;
            Ok(Self {
                authority: authority.clone(),
                guard: recovery::guard(path.as_ref(), &registry_id, false)?,
                connection,
                registry_id,
                observer: None,
                registry_file: same_file::Handle::from_path(path.as_ref())?,
            })
        })
        .await?
    }

    pub(crate) fn verifier(&self) -> &AuthorityVerifier {
        &self.authority
    }

    pub(crate) fn is_registry_file(&self, path: &Path) -> laravel::Result<bool> {
        let file = same_file::Handle::from_path(path)?;
        Ok(self.registry_file == file || same_file::Handle::from_path(&self.guard)? == file)
    }

    /// Allocate a supplied canonical identity without replacing an existing
    /// allocation, including a retired tombstone.
    pub async fn create(
        &self,
        id: &TenantId,
        metadata: &TenantMetadata,
    ) -> laravel::Result<RegistryRecord> {
        let attempt = self
            .authority
            .attempt(crate::audit::Action::Create, Some(id), None);
        attempt.finish(self.try_create(id, metadata).await)
    }

    async fn try_create(
        &self,
        id: &TenantId,
        metadata: &TenantMetadata,
    ) -> laravel::Result<RegistryRecord> {
        self.transact(async |tx| {
            self.notify(
                tx,
                vec![Mutation::Tenant {
                    tenant: id.clone(),
                    revision: 1,
                    kind: TenantMutation::Created,
                }],
            )
            .await?;
            let row = tx
                .query(
                    "INSERT INTO tenancy_registry (identity, revision, active, metadata)
                     VALUES (?, 1, 1, ?)
                     ON CONFLICT(identity) DO NOTHING
                     RETURNING identity, revision, active, metadata",
                )
                .bind(id.canonical_bytes())
                .bind(metadata.encode()?)
                .insert_returning_as::<StoredRecord>()
                .await?
                .ok_or(RegistryError::DuplicateIdentity)?
                .validate(&self.registry_id)?;
            if row.tenant_id() != id || row.revision().number() != 1 || !row.is_active() {
                return Err(RegistryError::CorruptRecord.into());
            }
            Ok(row)
        })
        .await
    }

    /// Allocate a generated identity. Retry only an explicitly confirmed
    /// identity collision; errors or uncertain commits must not be retried.
    pub async fn create_generated<G: TenantIdGenerator>(
        &self,
        generator: &G,
        namespace: Option<&TenantNamespace>,
        metadata: &TenantMetadata,
        max_attempts: u8,
    ) -> laravel::Result<RegistryRecord> {
        let attempt = self
            .authority
            .attempt(crate::audit::Action::Generate, None, None);
        attempt.finish(
            self.try_create_generated(generator, namespace, metadata, max_attempts)
                .await,
        )
    }

    async fn try_create_generated<G: TenantIdGenerator>(
        &self,
        generator: &G,
        namespace: Option<&TenantNamespace>,
        metadata: &TenantMetadata,
        max_attempts: u8,
    ) -> laravel::Result<RegistryRecord> {
        self.authority.require_central()?;
        if !(1..=MAX_GENERATION_ATTEMPTS).contains(&max_attempts) {
            return Err(RegistryError::InvalidGenerator.into());
        }
        for _ in 0..max_attempts {
            self.authority.require_central()?;
            let id = generator.generate()?;
            let id = match namespace {
                Some(namespace) => id.with_namespace(namespace),
                None if id.namespace().is_none() => Ok(id),
                None => return Err(RegistryError::InvalidIdentity.into()),
            }
            .map_err(|_| RegistryError::InvalidIdentity)?;
            match self.create(&id, metadata).await {
                Err(error)
                    if error.downcast_ref::<RegistryError>()
                        == Some(&RegistryError::DuplicateIdentity) => {}
                result => return result,
            }
        }
        Err(RegistryError::CollisionLimit.into())
    }

    /// Read one allocation, including retired tombstones.
    pub async fn get(&self, id: &TenantId) -> laravel::Result<Option<RegistryRecord>> {
        self.transact(async |tx| self.read_record(tx, id).await)
            .await
    }

    /// Read the current execution's own active central record when trusted
    /// policy explicitly granted registry read access. Tenant scope remains
    /// active throughout the read. The result is a point-in-time snapshot.
    pub async fn read_authorized_tenant(&self) -> laravel::Result<RegistryRecord> {
        crate::scope::current_durable()?
            .ok_or(crate::ScopeError::Conflict)?
            .read_registry(self)
            .await
    }

    async fn read_record(
        &self,
        tx: &mut Transaction<'_>,
        id: &TenantId,
    ) -> laravel::Result<Option<RegistryRecord>> {
        let row = tx
            .query(
                "SELECT identity, revision, active, metadata FROM tenancy_registry
                 WHERE identity = ?",
            )
            .bind(id.canonical_bytes())
            .select_one_as::<StoredRecord>()
            .await?
            .map(|row| row.validate(&self.registry_id))
            .transpose()?;
        if row.as_ref().is_some_and(|row| row.tenant_id() != id) {
            return Err(RegistryError::CorruptRecord.into());
        }
        Ok(row)
    }

    /// List allocations, including retired tombstones, in binary key order.
    /// The experimental registry does not yet provide pagination or filters.
    pub async fn list(&self) -> laravel::Result<Vec<RegistryRecord>> {
        self.transact(async |tx| {
            tx.query(
                "SELECT identity, revision, active, metadata FROM tenancy_registry
                 ORDER BY identity",
            )
            .select_as::<StoredRecord>()
            .await?
            .into_iter()
            .map(|row| row.validate(&self.registry_id))
            .collect()
        })
        .await
    }

    /// Verify an earlier observation is still active in this durable store.
    /// This is a point-in-time check, not a lease or an execution grant.
    pub async fn verify_current(&self, expected: &RegistryRevision) -> laravel::Result<()> {
        self.authority.require_central()?;
        self.verify_store_revision(expected)?;
        let row = self.get(expected.tenant_id()).await?;
        if row
            .as_ref()
            .is_some_and(|row| row.is_active() && row.revision() == expected)
        {
            Ok(())
        } else {
            Err(RegistryError::StaleRevision.into())
        }
    }

    /// Compare-and-swap the application profile, invalidating the old revision.
    pub async fn replace_metadata(
        &self,
        expected: &RegistryRevision,
        metadata: &TenantMetadata,
    ) -> laravel::Result<RegistryRecord> {
        let attempt = self.authority.attempt(
            crate::audit::Action::Metadata,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(self.change(expected, Change::Metadata(metadata)).await)
    }

    /// Invalidate an observed active revision (e.g. policy changed).
    pub async fn rotate(&self, expected: &RegistryRevision) -> laravel::Result<RegistryRecord> {
        let attempt = self.authority.attempt(
            crate::audit::Action::Rotate,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(self.change(expected, Change::Rotate).await)
    }

    /// Retire without releasing the identity for reuse. Resource cleanup,
    /// local grant revocation and reactivation are intentionally separate.
    pub async fn retire(&self, expected: &RegistryRevision) -> laravel::Result<RegistryRecord> {
        let attempt = self.authority.attempt(
            crate::audit::Action::Retire,
            Some(expected.tenant_id()),
            None,
        );
        attempt.finish(self.change(expected, Change::Retire).await)
    }

    async fn change(
        &self,
        expected: &RegistryRevision,
        change: Change<'_>,
    ) -> laravel::Result<RegistryRecord> {
        self.authority.require_central()?;
        self.verify_store_revision(expected)?;
        if expected.number() == i64::MAX {
            return Err(RegistryError::RevisionExhausted.into());
        }
        self.transact(async |tx| {
            // Validate the old row too; replacing metadata must not silently
            // repair a corrupted record or authorize a stale observation.
            let current = tx.query(
                "SELECT identity, revision, active, metadata FROM tenancy_registry
                 WHERE identity = ?",
            )
            .bind(expected.tenant_id().canonical_bytes())
            .select_one_as::<StoredRecord>()
            .await?
            .ok_or(RegistryError::StaleRevision)?
            .validate(&self.registry_id)?;
            if !current.is_active() || current.revision() != expected {
                return Err(RegistryError::StaleRevision.into());
            }
            if self.observer.is_some() {
                let kind = match change {
                    Change::Metadata(_) => TenantMutation::MetadataChanged,
                    Change::Rotate => TenantMutation::Rotated,
                    Change::Retire => TenantMutation::Retired,
                };
                let tenant = expected.tenant_id();
                let mut events = vec![Mutation::Tenant {
                    tenant: tenant.clone(),
                    revision: expected.number() + 1,
                    kind,
                }];
                if matches!(change, Change::Retire) {
                    let previous = domains::names(tx, tenant).await?;
                    events.extend(lifecycle::diff(&[(tenant, &previous, &[])]));
                }
                self.notify(tx, events).await?;
            }
            if matches!(change, Change::Retire) {
                domains::clear(tx, expected.tenant_id()).await?;
            }
            let row = match change {
                Change::Metadata(metadata) => {
                    tx.query(
                        "UPDATE tenancy_registry SET metadata = ?, revision = revision + 1
                         WHERE identity = ? AND revision = ? AND active = 1 AND revision < 9223372036854775807
                         RETURNING identity, revision, active, metadata",
                    )
                    .bind(metadata.encode()?)
                    .bind(expected.tenant_id().canonical_bytes())
                    .bind(expected.number())
                    .update_returning_as::<StoredRecord>()
                    .await?
                }
                Change::Rotate | Change::Retire => {
                    let active = if matches!(change, Change::Rotate) { 1_i64 } else { 0_i64 };
                    tx.query(
                        "UPDATE tenancy_registry SET active = ?, revision = revision + 1
                         WHERE identity = ? AND revision = ? AND active = 1 AND revision < 9223372036854775807
                         RETURNING identity, revision, active, metadata",
                    )
                    .bind(active)
                    .bind(expected.tenant_id().canonical_bytes())
                    .bind(expected.number())
                    .update_returning_as::<StoredRecord>()
                    .await?
                }
            }
            .ok_or(RegistryError::StaleRevision)?
            .validate(&self.registry_id)?;
            if row.tenant_id() != expected.tenant_id()
                || row.revision().number() != expected.number() + 1
                || row.is_active() == matches!(change, Change::Retire)
            {
                return Err(RegistryError::CorruptRecord.into());
            }
            Ok(row)
        })
        .await
    }

    pub(crate) fn verify_store_revision(
        &self,
        expected: &RegistryRevision,
    ) -> Result<(), RegistryError> {
        if expected.registry_id == self.registry_id {
            Ok(())
        } else {
            Err(RegistryError::ForeignStore)
        }
    }

    pub(crate) async fn transact<T, F>(&self, operation: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    {
        let transaction = Box::pin(self.connection.transaction(async |tx| {
            if read_store(tx).await? != self.registry_id {
                return Err(RegistryError::ForeignStore.into());
            }
            let output = operation(tx).await?;
            // Recheck after the callback, before native commit admission.
            self.authority.require_central()?;
            Ok(output)
        }));
        within_central(&self.authority, transaction).await?
    }
}

// Identity-only lookup is not durable execution admission. Use the distinct
// DurableAuthority and ResolveDurableTenant with durable resource catalogs.
impl TenantRegistry for SqliteRegistry {
    type Error = laravel::Error;

    async fn find(&self, id: &TenantId) -> laravel::Result<Option<TenantId>> {
        Ok(self
            .get(id)
            .await?
            .filter(RegistryRecord::is_active)
            .map(|row| row.version.id))
    }
}

#[derive(Clone, Copy)]
enum Change<'a> {
    Metadata(&'a TenantMetadata),
    Rotate,
    Retire,
}

pub(crate) fn private_connection(path: &Path) -> laravel::Result<Connection> {
    let path = path.canonicalize()?;
    if !path.metadata()?.is_file() {
        return Err(RegistryError::InvalidStore.into());
    }
    let options = SqliteOptions::new().filename(path).create_if_missing(false);
    let mut config = Database::default();
    // Queue this handle's transactions before SQLite's single writer lock.
    // Independent registry handles still coordinate through the database.
    config.add_connection(
        "tenancy_registry",
        ConnectionConfig::sqlite(options).max_connections(1),
    );
    DatabaseManager::new(&config, ".").connection("tenancy_registry")
}

async fn read_store(tx: &mut Transaction<'_>) -> laravel::Result<String> {
    let store = tx
        .query("SELECT registry_id, schema_version FROM tenancy_registry_meta WHERE singleton = 1")
        .select_one_as::<StoreRow>()
        .await?
        .ok_or(RegistryError::InvalidStore)?;
    let uuid = store
        .registry_id
        .parse::<Uuid>()
        .map_err(|_| RegistryError::InvalidStore)?;
    if store.schema_version != SCHEMA_VERSION || uuid.to_string() != store.registry_id {
        return Err(RegistryError::InvalidStore.into());
    }
    Ok(store.registry_id)
}
