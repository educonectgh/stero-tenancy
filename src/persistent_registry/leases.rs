//! Shared durable lease representations for the SQLite and native registries.

use super::RegistryRevision;
use crate::TenantSnapshot;

/// Outstanding execution and operation leases. A retired or rotated tenant
/// may still have already-admitted work. Never infer completion from elapsed
/// time, cancellation or a failed client response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrainStatus {
    pub executions: i64,
    pub operations: i64,
    pub stale: i64,
}

impl DrainStatus {
    pub fn is_drained(&self) -> bool {
        self.executions == 0 && self.operations == 0
    }
}

/// A private, single-release token. No Drop release: native finalization can
/// outlive a cancelled future. An uncertain lease remains for reconciliation.
pub(crate) struct Lease {
    // Store and revision can match across issuers and local incarnations.
    pub(super) owner: TenantSnapshot,
    pub(super) id: String,
    pub(super) revision: RegistryRevision,
    pub(super) parent: String,
}

impl Lease {
    pub(crate) fn revision(&self) -> &RegistryRevision {
        &self.revision
    }

    pub(super) fn kind(&self) -> i64 {
        if self.parent.is_empty() { 0 } else { 1 }
    }
}
