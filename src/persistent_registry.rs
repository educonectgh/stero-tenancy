//! Driver-independent registry contracts and feature-gated persistent implementations.
//!
//! The experimental durable central registry uses Laravel Rust's native
//! connections through `sqlite`, `postgres`, or `mysql`. Revisions and durable leases fence explicitly
//! admitted tenant work. Registry records and revisions alone confer no authorization.

mod types;
pub use types::{DomainOwner, RegistryError, RegistryRecord, RegistryRevision, TenantMetadata};

mod contract;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub(crate) use contract::AdmissionStore;
pub use contract::CentralRegistry;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
mod database_events;
#[cfg(feature = "sqlite")]
pub(crate) use database_events::{
    lock_offline_receipt, reserve_offline_receipt, settle_offline_receipt,
};
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
mod domains;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub mod fleet;
mod generation;
#[cfg(feature = "sqlite")]
pub mod impersonation;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
mod leases;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub mod native;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub mod sync;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub(crate) mod urls;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub use database_events::{
    DatabaseEvent, DatabaseEventError, DatabaseOperation, DatabaseOutcome, Recorded,
    ReviewedOutcome,
};
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub(crate) mod lifecycle;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
mod recovery;
#[cfg(feature = "sqlite")]
mod sqlite;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub use leases::DrainStatus;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub(crate) use leases::Lease;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub use lifecycle::{Mutation, Stage, TenantMutation};
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub use recovery::Reconciliation;
#[cfg(feature = "sqlite")]
pub use sqlite::SqliteRegistry;
#[cfg(feature = "sqlite")]
pub(crate) use sqlite::private_connection;
#[cfg(feature = "sqlite")]
use sqlite::{StoredRecord, read_store};

#[cfg(feature = "sqlite")]
use laravel::db;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use laravel::db::Transaction;

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use crate::TenantId;

pub use generation::{BuiltinIdGenerator, TenantIdGenerator};

/// Maximum characters in generated application tenant keys (a hyphenated UUID).
pub const TENANT_ID_LENGTH: usize = 36;

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
const MAX_GENERATION_ATTEMPTS: u8 = 16;

#[cfg(feature = "sqlite")]
fn now_ms() -> laravel::Result<i64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
