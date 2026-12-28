use super::*;
use crate::database::maintenance::{CentralReport, Migration, Mode, Operation};

/// A central manifest never implicitly selects tenant files.
pub struct CentralFresh<'a, P> {
    pool: &'a Pool<P>,
    migrations: &'a [Migration],
    pub_preview: CentralReport,
    retired: Vec<RegistryRevision>,
}
pub struct FreshResult {
    pub central: CentralReport,
    pub removed: Vec<TenantId>,
    /// Physical effects may be partial. Inspect and retry through purge_retired.
    pub unresolved: Vec<TenantId>,
}
impl<P: Provisioner> Pool<P> {
    pub async fn preview_central_fresh<'a>(
        &'a self,
        migrations: &'a [Migration],
    ) -> Result<CentralFresh<'a, P>> {
        let pub_preview = self
            .registry
            .maintain_central(migrations, &[], Operation::Fresh, Mode::Preview)
            .await?;
        Ok(CentralFresh {
            pool: self,
            migrations,
            pub_preview,
            retired: Vec::new(),
        })
    }
}
impl<P: Provisioner> CentralFresh<'_, P> {
    pub fn preview(&self) -> &CentralReport {
        &self.pub_preview
    }
    pub fn targets(&self) -> &[RegistryRevision] {
        &self.retired
    }
    pub async fn include_retired(
        mut self,
        targets: Vec<RegistryRevision>,
        authorize: impl Fn(&RegistryRevision) -> bool,
    ) -> Result<Self> {
        if targets.is_empty() || !self.retired.is_empty() {
            return Err(invalid());
        }
        let mut seen = std::collections::HashSet::new();
        for target in &targets {
            if !authorize(target) || !seen.insert(target.tenant_id()) {
                return Err(invalid());
            }
            self.pool.purge_retired(target, Purge::Preview).await?;
        }
        self.retired = targets;
        Ok(self)
    }
    pub async fn confirm(
        self,
        approve_central: bool,
        approve_removal: bool,
    ) -> Result<FreshResult> {
        if !approve_central || approve_removal == self.retired.is_empty() {
            return Err(invalid());
        }
        for target in &self.retired {
            self.pool.purge_retired(target, Purge::Preview).await?;
        }
        let central = self
            .pool
            .registry
            .confirm_central_fresh(self.migrations, &self.pub_preview)
            .await?;
        let mut result = FreshResult {
            central,
            removed: Vec::new(),
            unresolved: Vec::new(),
        };
        for target in self.retired {
            if self
                .pool
                .purge_retired(&target, Purge::Confirm)
                .await
                .is_ok()
            {
                result.removed.push(target.tenant_id().clone())
            } else {
                result.unresolved.push(target.tenant_id().clone())
            }
        }
        Ok(result)
    }
}
