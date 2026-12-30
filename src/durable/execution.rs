//! Central control-plane execution over a fixed active registry snapshot.
use super::{DurableAuthority, run_durable_tenant};
use crate::{ScopeError, TenantId, persistent_registry::RegistryRecord};

use crate::persistent_registry::RegistryRevision;

/// One process, one admitted job at a time. A workflow is a capability,
/// not a serialized list of job parameters. Reuse it to retry failures.
pub struct Workflow {
    steps: Vec<(RegistryRevision, bool)>,
}

impl DurableAuthority {
    pub async fn workflow(
        &self,
        ids: Vec<TenantId>,
        allow: impl Fn(&RegistryRecord) -> bool,
    ) -> laravel::Result<Workflow> {
        let count = ids.len();
        let wanted: HashSet<_> = ids.into_iter().collect();
        if count == 0 || count > 1024 || wanted.len() != count {
            return Err(ScopeError::Conflict.into());
        }
        let mut steps = Vec::new();
        for row in self.registry().list().await? {
            if wanted.contains(row.tenant_id()) {
                if !row.is_active() || !allow(&row) {
                    return Err(ScopeError::Conflict.into());
                }
                steps.push((row.revision().clone(), false));
            }
        }
        if steps.len() != count {
            return Err(ScopeError::Conflict.into());
        }
        Ok(Workflow { steps })
    }
}

impl Workflow {
    pub async fn resume<F>(
        &mut self,
        issuer: &DurableAuthority,
        allow: impl Fn(&RegistryRevision) -> bool,
        mut job: impl FnMut(TenantId) -> F,
    ) -> laravel::Result<usize>
    where
        F: Future<Output = laravel::Result<()>>,
    {
        issuer.registry().verifier()?.require_central()?;
        let mut completed = 0;
        for (rev, done) in &mut self.steps {
            if *done {
                continue;
            }
            let candidate = issuer.observe(rev.tenant_id()).await?;
            if candidate.revision() != rev || !allow(rev) {
                return Err(ScopeError::Conflict.into());
            }
            let grant = issuer.authorize(candidate)?;
            run_durable_tenant(grant, async { job(rev.tenant_id().clone()).await }).await?;
            *done = true;
            completed += 1;
        }
        Ok(completed)
    }
}
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
};

pub enum Selection {
    AllActive,
    Only(Vec<TenantId>),
}

#[derive(Clone, Copy)]
pub enum FailurePolicy {
    Stop,
    Continue,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome<T> {
    Completed(T),
    Failed,
    Cancelled,
    Skipped,
}

impl DurableAuthority {
    /// Require central scope. Validate the complete selection and application
    /// policy before the first effect. Cancellation is cooperative between
    /// operations. Dropping this future never detaches tenant work.
    pub async fn execute_selected<T, F>(
        &self,
        selection: Selection,
        policy: FailurePolicy,
        cancel: &AtomicBool,
        allowed: impl Fn(&RegistryRecord) -> bool,
        mut operation: impl FnMut(TenantId) -> F,
    ) -> laravel::Result<Vec<(TenantId, Outcome<T>)>>
    where
        F: Future<Output = laravel::Result<T>>,
    {
        let mut rows = self.registry().list().await?;
        rows.retain(RegistryRecord::is_active);
        if let Selection::Only(ids) = selection {
            let count = ids.len();
            let wanted: HashSet<_> = ids.into_iter().collect();
            rows.retain(|row| wanted.contains(row.tenant_id()));
            if count == 0 || wanted.len() != count || rows.len() != count {
                return Err(ScopeError::Conflict.into());
            }
        }
        rows.sort_by_cached_key(|row| row.tenant_id().canonical_bytes());
        if rows.iter().any(|row| !allowed(row)) {
            return Err(ScopeError::Conflict.into());
        }
        let mut results = Vec::with_capacity(rows.len());
        let mut stopped = false;
        for row in rows {
            let id = row.tenant_id().clone();
            let outcome = if stopped {
                Outcome::Skipped
            } else if cancel.load(Ordering::Acquire) {
                stopped = true;
                Outcome::Cancelled
            } else {
                let result = async {
                    let grant = self.authorize(self.observe_record(&row).await?)?;
                    run_durable_tenant(grant, async { operation(id.clone()).await }).await
                }
                .await;
                match result {
                    Ok(value) => Outcome::Completed(value),
                    Err(_) => {
                        stopped = matches!(policy, FailurePolicy::Stop);
                        Outcome::Failed
                    }
                }
            };
            results.push((id, outcome));
        }
        Ok(results)
    }
}
