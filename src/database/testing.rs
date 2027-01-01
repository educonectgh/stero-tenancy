//! Isolated Laravel SQLite fixtures for application tests.
use super::{TenantConnection, TenantDatabases};
use crate::{Authority, TenantId, run_central, run_tenant};
use laravel::{Result, db::Transaction};

/// One private database per tenant, scoped to a single test.
pub struct TenantTest {
    authority: Authority,
    databases: TenantDatabases,
}

impl TenantTest {
    /// Run the application's transactional schema and seed callback once per database.
    pub async fn refresh(
        tenants: &[TenantId],
        initialize: impl for<'a, 'b> AsyncFn(&'a TenantId, &'a mut Transaction<'b>) -> Result<()>,
    ) -> Result<Self> {
        let authority = Authority::new();
        for tenant in tenants {
            authority.activate(tenant)?;
        }
        let targets = tenants
            .iter()
            .enumerate()
            .map(|(i, id)| (id.clone(), format!("tenant_{i}")));
        let databases = run_central(
            authority.grant_central()?,
            TenantDatabases::sqlite_memory(&authority.verifier(), targets, initialize),
        )
        .await??;
        Ok(Self {
            authority,
            databases,
        })
    }

    /// Use the same guarded connection and task-local scope as application code.
    pub async fn as_tenant<T>(
        &self,
        id: &TenantId,
        test: impl AsyncFnOnce(TenantConnection) -> Result<T>,
    ) -> Result<T> {
        let snapshot = self.authority.verifier().snapshot_tenant(id)?;
        run_tenant(self.authority.grant_tenant(snapshot)?, async {
            test(self.databases.current()?).await
        })
        .await?
    }
}
