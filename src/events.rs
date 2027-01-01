//! Native Laravel Rust tenancy events.
//!
//! Registry before-operation events run at dispatch. Registry after-operation
//! events follow Laravel's default delivery, which waits for commit inside a
//! transaction. Execution events run at their lifecycle boundaries.
//!
//! Register listeners on the Laravel application builder. This example
//! dispatches a synthetic event to exercise the registration without a
//! database. In an application, the registry dispatches `TenantCreated`
//! after committing a tenant record.
//!
//! ```
//! use std::sync::{Arc, Mutex};
//!
//! use laravel::{Application, config::Env, event::Event};
//! use stero_tenancy::{TenantId, events::TenantCreated};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> laravel::Result<()> {
//! let received = Arc::new(Mutex::new(None));
//! let app = Application::configure()
//!     .replace_env(Env::default())
//!     .with_events({
//!         let received = Arc::clone(&received);
//!         move |events, _| {
//!             events.listen(move |event: Event<TenantCreated>| {
//!                 let received = Arc::clone(&received);
//!                 async move {
//!                     *received.lock().unwrap() = Some((event.tenant.clone(), event.revision));
//!                 }
//!             });
//!         }
//!     })
//!     .create();
//!
//! let tenant: TenantId = "school-a".parse()?;
//! app.scope(async || {
//!     TenantCreated {
//!         tenant: tenant.clone(),
//!         revision: 1,
//!     }
//!     .dispatch()
//!     .await
//! })
//! .await?;
//! assert_eq!(*received.lock().unwrap(), Some((tenant, 1)));
//! # Ok(())
//! # }
//! ```

mod database;
mod domain;
mod fleet;
mod tenancy;

use laravel::event::Event;

use crate::TenantId;

pub use database::*;
pub use domain::{
    CreatingDomain, DeletingDomain, DomainCreated, DomainDeleted, DomainSaved, DomainUpdated,
    SavingDomain, UpdatingDomain,
};
pub use fleet::*;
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

/// The identity and proposed revision for a tenant's logical deletion.
/// Dispatched after `RetiringTenant` and before the registry writes the tombstone.
#[derive(Event)]
#[event(at_dispatch)]
pub struct DeletingTenant {
    pub tenant: TenantId,
    pub revision: i64,
}

/// The identity and persisted revision of the retired tenant's tombstone.
/// Dispatched after `TenantRetired`. Physical resource cleanup is separate.
#[derive(Event)]
pub struct TenantDeleted {
    pub tenant: TenantId,
    pub revision: i64,
}

/// A local mutation committed to the synchronization journal. A missing
/// source indicates a central mutation. Contains no projected attributes.
#[derive(Event)]
pub struct SyncedResourceSaved {
    pub kind: &'static str,
    pub global_id: u128,
    pub version: i64,
    pub action: &'static str,
    pub source: Option<TenantId>,
}

/// A destination acknowledged a version. Observation only, never a command
/// to propagate the same mutation back to its source.
#[derive(Event)]
pub struct SyncedResourceSavedInForeignDatabase {
    pub kind: &'static str,
    pub global_id: u128,
    pub version: i64,
    pub tenant: TenantId,
    pub revision: i64,
}

/// The central resource mapping was attached at this tenant revision.
#[derive(Event)]
pub struct CentralResourceAttachedToTenant {
    pub kind: &'static str,
    pub global_id: u128,
    pub version: i64,
    pub tenant: TenantId,
    pub revision: i64,
}

/// The central resource mapping was detached at this tenant revision.
#[derive(Event)]
pub struct CentralResourceDetachedFromTenant {
    pub kind: &'static str,
    pub global_id: u128,
    pub version: i64,
    pub tenant: TenantId,
    pub revision: i64,
}

/// The central master committed a tombstone or, when forced, a purge.
#[derive(Event)]
pub struct SyncMasterDeleted {
    pub kind: &'static str,
    pub global_id: u128,
    pub version: i64,
    pub force: bool,
}

/// The central master committed a restoration from its soft-deleted state.
#[derive(Event)]
pub struct SyncMasterRestored {
    pub kind: &'static str,
    pub global_id: u128,
    pub version: i64,
}

/// An originating deletion committed to the journal or a destination
/// acknowledged one. Tenant and revision are both absent for a central origin.
#[derive(Event)]
pub struct SyncedResourceDeleted {
    pub kind: &'static str,
    pub global_id: u128,
    pub version: i64,
    pub tenant: Option<TenantId>,
    pub revision: Option<i64>,
    pub force: bool,
}
