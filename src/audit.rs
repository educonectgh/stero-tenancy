//! Bounded, issuer-local diagnostic evidence. Never retain raw names,
//! identifiers, grant material, exception strings or SQL bindings.
use crate::{Authority, AuthorityVerifier, CentralGrant, ScopeError, TenantId, scope};
use std::{
    collections::VecDeque,
    hash::{BuildHasher, RandomState},
    num::NonZeroU64,
    sync::Mutex,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Initialize,
    Open,
    Catalog,
    Create,
    Generate,
    Metadata,
    Activate,
    Rotate,
    Retire,
    Domains,
    Transfer,
    Reconcile,
    Checkpoint,
    DatabaseMaintenance,
    DatabaseProvision,
    DatabaseDelete,
    DatabaseLogin,
    DatabaseGrant,
    Secrets,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Actor {
    Missing,
    Foreign,
    Central(Option<NonZeroU64>),
    Tenant(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Denied,
    /// Includes canceled work and native errors. Never infer rollback.
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub actor: Actor,
    pub action: Action,
    pub target: Option<u64>,
    pub destination: Option<u64>,
    pub outcome: Outcome,
}

#[derive(Default)]
pub(crate) struct Audit {
    key: RandomState,
    entries: Mutex<VecDeque<AuditEntry>>,
}

impl Authority {
    /// Correlation reference assigned by trusted policy. Not a credential.
    pub fn grant_central_for(&self, actor: NonZeroU64) -> Result<CentralGrant, ScopeError> {
        let mut grant = self.grant_central()?;
        grant.0.actor = Some(actor);
        Ok(grant)
    }
    /// Newest 256 non-successes in completion order, oldest first.
    pub fn audit_entries(&self) -> Result<Vec<AuditEntry>, ScopeError> {
        let verifier = self.verifier();
        let entries = verifier
            .audit
            .entries
            .lock()
            .map_err(|_| ScopeError::Unavailable)?;
        Ok(entries.iter().copied().collect())
    }
    /// Issuer-local correlation only. Never authorize from this value.
    pub fn audit_tag(&self, id: &TenantId) -> u64 {
        self.verifier().tag(id)
    }
}

impl AuthorityVerifier {
    pub(crate) fn tag(&self, id: &TenantId) -> u64 {
        self.audit.key.hash_one(id)
    }
    pub(crate) fn attempt(
        &self,
        action: Action,
        target: Option<&TenantId>,
        destination: Option<&TenantId>,
    ) -> Attempt<'_> {
        Attempt {
            audit: &self.audit,
            entry: Some(AuditEntry {
                actor: scope::actor_for(self),
                action,
                target: target.map(|id| self.tag(id)),
                destination: destination.map(|id| self.tag(id)),
                outcome: Outcome::Unconfirmed,
            }),
        }
    }
}

pub(crate) struct Attempt<'a> {
    audit: &'a Audit,
    entry: Option<AuditEntry>,
}
impl Attempt<'_> {
    pub(crate) fn finish_scope<T>(
        mut self,
        result: Result<T, ScopeError>,
    ) -> Result<T, ScopeError> {
        if result.is_ok() {
            self.entry = None;
        } else if let Some(entry) = &mut self.entry {
            entry.outcome = Outcome::Denied;
        }
        result
    }

    pub(crate) fn finish<T>(mut self, result: laravel::Result<T>) -> laravel::Result<T> {
        match &result {
            Ok(_) => self.entry = None,
            Err(e) => {
                if let Some(entry) = &mut self.entry
                    && (e.downcast_ref::<ScopeError>().is_some()
                        || registry_denial(e)
                        || e.downcast_ref::<std::io::Error>()
                            .is_some_and(|err| err.kind() == std::io::ErrorKind::InvalidInput))
                {
                    entry.outcome = Outcome::Denied;
                }
            }
        }
        result
    }
}
impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if let Some(entry) = self.entry.take() {
            let mut entries = self.audit.entries.lock().unwrap_or_else(|e| e.into_inner());
            if entries.len() == 256 {
                entries.pop_front();
            }
            entries.push_back(entry);
        }
    }
}

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
fn registry_denial(error: &laravel::Error) -> bool {
    use crate::persistent_registry::DatabaseEventError;

    error
        .downcast_ref::<crate::persistent_registry::RegistryError>()
        .is_some()
        || error
            .downcast_ref::<DatabaseEventError>()
            .is_some_and(|failure| *failure != DatabaseEventError::CorruptEvent)
}

#[cfg(not(any(feature = "sqlite", feature = "postgres", feature = "mysql")))]
fn registry_denial(_: &laravel::Error) -> bool {
    false
}
