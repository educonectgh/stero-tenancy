//! Explicit, generation-aware tenant execution and guarded resource access.
//!
//! The trusted application authorizes work before issuing a grant. Identifiers,
//! registry results and read-only verifiers cannot confer authority.

mod authority;
mod identity;
mod registry;
mod scope;

pub mod database;
pub mod http;

pub use authority::{Authority, AuthorityVerifier, CentralGrant, TenantGrant, TenantSnapshot};
pub use identity::{InvalidTenantId, TenantId};
pub use registry::{BoundRegistry, LookupError, TenantRegistry, lookup_tenant};
pub use scope::{
    ScopeError, current_tenant, require_central, require_tenant, run_central, run_tenant,
};
