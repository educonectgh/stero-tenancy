use std::{error::Error, fmt};

use serde_json::{Map, Value};

use crate::TenantId;

const MAX_METADATA_BYTES: usize = 65_536;

/// The owning tenant and whether the domain is primary for that tenant.
#[derive(Clone, PartialEq, Eq)]
pub struct DomainOwner {
    pub tenant: TenantId,
    pub primary: bool,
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

    pub(super) fn encode(&self) -> Result<String, RegistryError> {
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
    pub(super) registry_id: String,
    pub(super) id: TenantId,
    pub(super) revision: i64,
}

impl RegistryRevision {
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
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
    pub(super) version: RegistryRevision,
    pub(super) active: bool,
    pub(super) metadata: TenantMetadata,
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
