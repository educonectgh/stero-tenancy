//! Keep proposal, physical work and confirmation separate. In particular,
//! neither a successful empty report nor receipt replay is a change.
use super::maintenance::{Change, Report};
use crate::{
    TenantId,
    events::*,
    persistent_registry::{
        DatabaseOperation, RegistryRevision,
        lifecycle::{dispatch_committed, proposal},
    },
};
use laravel::str::Uuid;

#[derive(Clone, Copy)]
pub(crate) struct DatabaseChange<'a> {
    tenant: &'a TenantId,
    target: DatabaseTarget,
    operation: DatabaseOperation,
}

impl<'a> DatabaseChange<'a> {
    pub(crate) fn registered(
        expected: &'a RegistryRevision,
        operation_id: Option<Uuid>,
        operation: DatabaseOperation,
    ) -> Self {
        Self {
            tenant: expected.tenant_id(),
            target: DatabaseTarget::Registered {
                revision: expected.number(),
                operation_id,
            },
            operation,
        }
    }

    pub(crate) fn allocation(
        tenant: &'a TenantId,
        version: i64,
        operation: DatabaseOperation,
    ) -> Self {
        Self {
            tenant,
            target: DatabaseTarget::Allocation { version },
            operation,
        }
    }

    pub(crate) async fn before(self) -> laravel::Result<()> {
        use DatabaseOperation::*;
        let tenant = self.tenant.clone();
        let target = self.target;
        match self.operation {
            Create => proposal(CreatingDatabase { tenant, target }).await,
            Migrate => proposal(MigratingDatabase { tenant, target }).await,
            Seed => proposal(SeedingDatabase { tenant, target }).await,
            Rollback => proposal(RollingBackDatabase { tenant, target }).await,
            Delete => proposal(DeletingDatabase { tenant, target }).await,
            Fresh => {
                proposal(RollingBackDatabase {
                    tenant: tenant.clone(),
                    target,
                })
                .await?;
                proposal(MigratingDatabase { tenant, target }).await
            }
            CompactHistory => Ok(()),
        }
    }

    pub(crate) async fn confirmed(self, result: &impl Effect) {
        use DatabaseOperation::*;
        let tenant = self.tenant.clone();
        let target = self.target;
        if !result.changed(self.tenant, self.operation) {
            return;
        }
        match self.operation {
            Create => dispatch_committed(DatabaseCreated { tenant, target }).await,
            Delete => dispatch_committed(DatabaseDeleted { tenant, target }).await,
            Seed => dispatch_committed(DatabaseSeeded { tenant, target }).await,
            Migrate => dispatch_committed(DatabaseMigrated { tenant, target }).await,
            Rollback => dispatch_committed(DatabaseRolledBack { tenant, target }).await,
            Fresh => {
                if result.changed(self.tenant, Rollback) {
                    dispatch_committed(DatabaseRolledBack {
                        tenant: tenant.clone(),
                        target,
                    })
                    .await;
                }
                if result.changed(self.tenant, Migrate) {
                    dispatch_committed(DatabaseMigrated { tenant, target }).await;
                }
            }
            CompactHistory => {}
        }
    }
}

/// Only trusted structural adapters and checked tenant reports can confirm work.
pub(crate) trait Effect {
    fn changed(&self, tenant: &TenantId, operation: DatabaseOperation) -> bool;
}

impl Effect for () {
    fn changed(&self, _: &TenantId, operation: DatabaseOperation) -> bool {
        matches!(
            operation,
            DatabaseOperation::Create | DatabaseOperation::Delete
        )
    }
}

impl Effect for Report {
    fn changed(&self, tenant: &TenantId, operation: DatabaseOperation) -> bool {
        use DatabaseOperation::*;
        self.applied
            && &self.tenant == tenant
            && self.changes.iter().any(|change| {
                matches!(
                    (operation, change),
                    (Rollback | Fresh, Change::Rollback(_))
                        | (Migrate | Fresh, Change::Migrate(_))
                        | (Seed, Change::Seed(_))
                )
            })
    }
}
