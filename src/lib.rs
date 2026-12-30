//! Explicit, generation-aware tenant execution and guarded resource access.
//!
//! The trusted application authorizes work before issuing a grant. Identifiers,
//! registry results and read-only verifiers cannot confer authority.

pub mod audit;
mod authority;
mod identity;
mod model;
mod registry;
mod scope;

#[cfg(feature = "sqlite")]
pub mod database;
#[cfg(feature = "sqlite")]
pub mod durable;
pub mod http;
#[cfg(feature = "sqlite")]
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
#[cfg(feature = "sqlite")]
pub use durable::NativeAdmission as TenancyManager;
#[cfg(feature = "sqlite")]
pub use provider::{ConfiguredTenancyProvider, DatabaseAdapter, TenancyConfig};
#[cfg(feature = "sqlite")]
pub mod queue;
#[cfg(feature = "sqlite")]
pub mod resources;
pub mod secrets;
