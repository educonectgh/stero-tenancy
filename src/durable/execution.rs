//! Central control-plane execution over a fixed active registry snapshot.
use super::{DurableAuthority, run_durable_tenant};
use crate::{ScopeError, TenantId, persistent_registry::RegistryRecord};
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
