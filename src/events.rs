//! Native Laravel Rust tenancy events.
//!
//! Registry before-operation events run at dispatch. Registry after-operation
//! events follow Laravel's default delivery, which waits for commit inside a
//! transaction. Execution events run at their lifecycle boundaries.

mod domain;
mod tenancy;

use laravel::event::Event;

use crate::TenantId;

pub use domain::{
    CreatingDomain, DeletingDomain, DomainCreated, DomainDeleted, DomainSaved, DomainUpdated,
    SavingDomain, UpdatingDomain,
};
pub use tenancy::{
    BootstrappingTenancy, EndingTenancy, InitializingTenancy, RevertedToCentralContext,
    RevertingToCentralContext, TenancyBootstrapped, TenancyEnded, TenancyInitialized,
};

/// The identity and proposed revision of a tenant about to be created.
#[derive(Event)]
#[event(at_dispatch)]
pub struct CreatingTenant {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and persisted revision of a created tenant.
#[derive(Event)]
pub struct TenantCreated {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and proposed revision of a tenant about to be saved.
#[derive(Event)]
#[event(at_dispatch)]
pub struct SavingTenant {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and persisted revision of a saved tenant.
#[derive(Event)]
pub struct TenantSaved {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and proposed revision of a tenant about to be updated.
#[derive(Event)]
#[event(at_dispatch)]
pub struct UpdatingTenant {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and persisted revision of an updated tenant.
#[derive(Event)]
pub struct TenantUpdated {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and proposed revision of a tenant about to be rotated.
#[derive(Event)]
#[event(at_dispatch)]
pub struct RotatingTenant {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and persisted revision of a rotated tenant.
#[derive(Event)]
pub struct TenantRotated {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and proposed revision of a tenant about to be retired.
#[derive(Event)]
#[event(at_dispatch)]
pub struct RetiringTenant {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and persisted revision of a retired tenant.
#[derive(Event)]
pub struct TenantRetired {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and proposed revision for a tenant deletion.
#[derive(Event)]
#[event(at_dispatch)]
pub struct DeletingTenant {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and persisted revision for a tenant deletion.
#[derive(Event)]
pub struct TenantDeleted {
    pub tenant: TenantId,
    pub revision: i64,
}
