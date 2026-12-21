//! Tenant identity and explicit async execution scopes.
//!
//! Application code authorizes the caller before entering a scope. Registry
//! lookup establishes existence only. Scope checks describe the current
//! execution context and are separate from application authorization.

mod identity;
mod registry;
mod scope;

pub mod database;
pub mod http;

pub use identity::{InvalidTenantId, TenantId};
pub use registry::{LookupError, TenantRegistry, lookup_tenant};
pub use scope::{
    ScopeError, current_tenant, require_central, require_tenant, run_central, run_tenant,
};
