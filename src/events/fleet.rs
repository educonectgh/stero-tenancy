//! Maintenance uses a registry revision. Pending slots and links use the
//! allocation version, which exists even before a tenant can be resolved.
use crate::TenantId;
use laravel::event::Event;

#[derive(Event)]
pub struct TenantMaintenanceModeEnabled {
    pub tenant: TenantId,
    pub revision: i64,
}

#[derive(Event)]
pub struct TenantMaintenanceModeDisabled {
    pub tenant: TenantId,
    pub revision: i64,
}

macro_rules! allocation_pair {
    ($before:ident, $after:ident) => {
        #[derive(Event)]
        #[event(at_dispatch)]
        pub struct $before {
            pub tenant: TenantId,
            pub version: i64,
        }

        #[derive(Event)]
        pub struct $after {
            pub tenant: TenantId,
            pub version: i64,
        }
    };
}

allocation_pair!(CreatingPendingTenant, PendingTenantCreated);
allocation_pair!(PullingPendingTenant, PendingTenantPulled);
allocation_pair!(CreatingStorageSymlink, StorageSymlinkCreated);
allocation_pair!(RemovingStorageSymlink, StorageSymlinkRemoved);
