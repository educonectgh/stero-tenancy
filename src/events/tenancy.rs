//! Tenant execution lifecycle events, delivered independently of transactions.

use laravel::event::Event;

use crate::TenantId;

/// An authorized tenant execution is initializing.
#[derive(Event)]
#[event(at_dispatch)]
pub struct InitializingTenancy {
    pub tenant: TenantId,
}

/// The authorized tenant scope has been confirmed.
#[derive(Event)]
#[event(at_dispatch)]
pub struct TenancyInitialized {
    pub tenant: TenantId,
}

/// Tenant bootstrapper activation is about to begin.
#[derive(Event)]
#[event(at_dispatch)]
pub struct BootstrappingTenancy {
    pub tenant: TenantId,
}

/// Tenant bootstrapper activation has succeeded.
#[derive(Event)]
#[event(at_dispatch)]
pub struct TenancyBootstrapped {
    pub tenant: TenantId,
}

/// Tenant execution is about to end.
#[derive(Event)]
#[event(at_dispatch)]
pub struct EndingTenancy {
    pub tenant: TenantId,
}

/// Tenant execution has ended.
#[derive(Event)]
#[event(at_dispatch)]
pub struct TenancyEnded {
    pub tenant: TenantId,
}

/// Restoration of the central context is about to begin.
#[derive(Event)]
#[event(at_dispatch)]
pub struct RevertingToCentralContext {
    pub tenant: TenantId,
}

/// The central context has been restored.
#[derive(Event)]
#[event(at_dispatch)]
pub struct RevertedToCentralContext {
    pub tenant: TenantId,
}
