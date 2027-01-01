//! Explicit, generation-aware tenant execution and guarded resource access.
//!
//! The trusted application authorizes work before issuing a grant. Identifiers,
//! registry results and read-only verifiers cannot confer authority.

pub mod audit;
mod authority;
pub mod events;
mod identity;
mod model;
mod registry;
mod scope;

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub mod database;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub mod durable;
pub mod http;
pub mod persistent_registry;

pub use authority::{Authority, AuthorityVerifier, CentralGrant, TenantGrant, TenantSnapshot};
pub use identity::{InvalidTenantId, TenantId, TenantKey, TenantKeyKind, TenantNamespace};
pub use model::{
    ModelRegistry, ModelRegistryError, TenantDomain, TenantModel, TenantModelSource,
    tenant_domain_id, tenant_model_id,
};
pub use registry::{BoundRegistry, LookupError, TenantRegistry, lookup_tenant};
pub use scope::{
    ScopeError, current_tenant, require_central, require_tenant, run_central, run_tenant,
    within_central, within_tenant,
};
pub mod identification;
pub mod lifecycle;
pub mod provider;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub use durable::NativeAdmission as TenancyManager;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub use provider::{ConfiguredTenancyProvider, DatabaseAdapter, TenancyConfig};
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub mod queue;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub mod resources;
pub mod secrets;
#[cfg(feature = "testing")]
pub mod testing;
