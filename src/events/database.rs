//! Observations of proposed and confirmed tenant database work.
use crate::TenantId;
use laravel::{event::Event, str::Uuid};

/// A registry revision and an allocation version are different fences.
/// Neither this value nor the operation ID authorizes resource access.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DatabaseTarget {
    Registered {
        revision: i64,
        operation_id: Option<Uuid>,
    },
    Allocation {
        version: i64,
    },
}

macro_rules! database_pair {
    ($before:ident, $after:ident) => {
        #[derive(Event)]
        #[event(at_dispatch)]
        pub struct $before {
            pub tenant: TenantId,
            pub target: DatabaseTarget,
        }

        #[derive(Event)]
        pub struct $after {
            pub tenant: TenantId,
            pub target: DatabaseTarget,
        }
    };
}

database_pair!(CreatingDatabase, DatabaseCreated);
database_pair!(MigratingDatabase, DatabaseMigrated);
database_pair!(SeedingDatabase, DatabaseSeeded);
database_pair!(RollingBackDatabase, DatabaseRolledBack);
database_pair!(DeletingDatabase, DatabaseDeleted);
