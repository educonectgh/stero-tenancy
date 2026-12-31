//! Process-local authorization issuer and read-only resource verifier.
//!
//! Give the issuer only to trusted application policy/control-plane code. A
//! verifier, tenant identifier or registry record cannot mint a grant. Neither
//! the issuer nor its grants are a distributed authorization service.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

use crate::{ScopeError, TenantId};

/// Privileged capability for one application/registry's authority state.
///
/// Create one at trusted application bootstrap, keep it out of request data
/// and ordinary resource consumers, and share only its verifier with resources.
/// Issuing a grant is the trusted application's authorization decision.
/// Distinct issuers are isolated even when their tenant IDs and generations match.
#[derive(Clone)]
pub struct Authority {
    verifier: AuthorityVerifier,
}

/// Read-only capability for checking the issuer's current generations.
/// It cannot issue grants or alter lifecycle state.
///
/// ```compile_fail
/// use stero_tenancy::Authority;
/// let verifier = Authority::new().verifier();
/// let _ = verifier.grant_central();
/// ```
#[derive(Clone)]
pub struct AuthorityVerifier {
    pub(crate) audit: Arc<crate::audit::Audit>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    next: u64,
    central: u64,
    active: HashMap<TenantId, u64>,
}

impl State {
    fn next_generation(&mut self) -> Result<u64, ScopeError> {
        self.next = self.next.checked_add(1).ok_or(ScopeError::Unavailable)?;
        Ok(self.next)
    }
}

/// An independently issued central execution grant. Consumed on scope entry.
pub struct CentralGrant(pub(crate) Credential);

/// An independently issued tenant execution grant. Consumed on scope entry.
pub struct TenantGrant(pub(crate) Credential);

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Mode {
    Central(u64),
    Tenant(TenantId, u64),
}

#[derive(Clone)]
pub(crate) struct Credential {
    pub(crate) actor: Option<std::num::NonZeroU64>,
    verifier: AuthorityVerifier,
    pub(crate) mode: Mode,
}

/// A resource's ownership snapshot, not an execution credential.
#[derive(Clone)]
pub struct TenantSnapshot(Credential);

impl Authority {
    /// Establish a new independent, initially empty authority.
    pub fn new() -> Self {
        Self {
            verifier: AuthorityVerifier {
                audit: Arc::default(),
                state: Arc::new(Mutex::new(State::default())),
            },
        }
    }

    /// Share this read-only verifier with registries and resource catalogs.
    pub fn verifier(&self) -> AuthorityVerifier {
        self.verifier.clone()
    }

    /// Activate a previously inactive identity with a never-reused generation.
    /// Duplicate active identities are rejected.
    pub fn activate(&self, tenant: &TenantId) -> Result<(), ScopeError> {
        let attempt = self
            .verifier
            .attempt(crate::audit::Action::Activate, Some(tenant), None);
        let result = (|| {
            let mut state = self.verifier.lock()?;
            if state.active.contains_key(tenant) {
                return Err(ScopeError::Conflict);
            }
            let generation = state.next_generation()?;
            state.active.insert(tenant.clone(), generation);
            Ok(())
        })();
        attempt.finish_scope(result)
    }

    /// Deny new admissions for this incarnation. Existing external effects are
    /// not undone; destructive cleanup/reassignment requires a separate drain.
    pub fn retire(&self, tenant: &TenantId) -> Result<(), ScopeError> {
        let attempt = self
            .verifier
            .attempt(crate::audit::Action::Retire, Some(tenant), None);
        let result = (|| {
            self.verifier
                .lock()?
                .active
                .remove(tenant)
                .map(|_| ())
                .ok_or(ScopeError::Stale)
        })();
        attempt.finish_scope(result)
    }

    /// Invalidate all grants and resource snapshots of an active tenant, for
    /// example after a policy or credential change. Build new resource catalogs
    /// before serving the new generation; do not reassign live resources.
    pub fn rotate_tenant(&self, tenant: &TenantId) -> Result<(), ScopeError> {
        let attempt = self
            .verifier
            .attempt(crate::audit::Action::Rotate, Some(tenant), None);
        let result = (|| {
            let mut state = self.verifier.lock()?;
            if !state.active.contains_key(tenant) {
                return Err(ScopeError::Stale);
            }
            let generation = state.next_generation()?;
            state.active.insert(tenant.clone(), generation);
            Ok(())
        })();
        attempt.finish_scope(result)
    }

    /// Invalidate previously issued central grants and scopes.
    pub fn rotate_central(&self) -> Result<(), ScopeError> {
        let mut state = self.verifier.lock()?;
        state.central = state.next_generation()?;
        Ok(())
    }

    /// Issue a grant only after trusted application policy authorizes central work.
    pub fn grant_central(&self) -> Result<CentralGrant, ScopeError> {
        let generation = self.verifier.lock()?.central;
        Ok(CentralGrant(Credential {
            actor: None,
            verifier: self.verifier.clone(),
            mode: Mode::Central(generation),
        }))
    }

    /// Issue a grant only after trusted application policy authorizes the
    /// snapshot captured before the policy decision. A concurrent rotation or
    /// retirement invalidates it; a new incarnation requires a new decision.
    pub fn grant_tenant(&self, owner: TenantSnapshot) -> Result<TenantGrant, ScopeError> {
        if !self.verifier.same(&owner.0.verifier) {
            return Err(ScopeError::Conflict);
        }
        owner.0.check_fresh()?;
        Ok(TenantGrant(owner.0))
    }
}

impl Default for Authority {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthorityVerifier {
    fn lock(&self) -> Result<MutexGuard<'_, State>, ScopeError> {
        self.state.lock().map_err(|_| ScopeError::Unavailable)
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    /// Capture an active incarnation before authorization; this is not a grant.
    pub fn snapshot_tenant(&self, tenant: &TenantId) -> Result<TenantSnapshot, ScopeError> {
        let generation = *self.lock()?.active.get(tenant).ok_or(ScopeError::Stale)?;
        Ok(TenantSnapshot(Credential {
            actor: None,
            verifier: self.clone(),
            mode: Mode::Tenant(tenant.clone(), generation),
        }))
    }

    /// Require a current central execution issued by this authority.
    pub fn require_central(&self) -> Result<(), ScopeError> {
        crate::scope::require_central_for(self)
    }
}

impl Credential {
    pub(crate) fn same_authority(&self, verifier: &AuthorityVerifier) -> bool {
        self.verifier.same(verifier)
    }

    pub(crate) fn same_issuer(&self, other: &Self) -> bool {
        self.verifier.same(&other.verifier)
    }

    /// Linearization point for local admission relative to retire/rotate.
    pub(crate) fn check_fresh(&self) -> Result<(), ScopeError> {
        let state = self.verifier.lock()?;
        let valid = match &self.mode {
            Mode::Central(generation) => state.central == *generation,
            Mode::Tenant(tenant, generation) => state.active.get(tenant) == Some(generation),
        };
        if valid {
            Ok(())
        } else {
            Err(ScopeError::Stale)
        }
    }
}

impl TenantSnapshot {
    /// The canonical local identifier observed before authorization.
    pub fn tenant_id(&self) -> &TenantId {
        match &self.0.mode {
            Mode::Tenant(id, _) => id,
            Mode::Central(_) => unreachable!("tenant snapshots are tenant-only"),
        }
    }

    /// Require fresh matching scope for this resource snapshot. Recheck at
    /// every new protected admission; this does not lease external effects.
    pub fn require_current(&self) -> Result<(), ScopeError> {
        crate::scope::require_owner(self)
    }

    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    pub(crate) fn issued_by(&self, authority: &AuthorityVerifier) -> bool {
        self.0.same_authority(authority)
    }

    pub(crate) fn matches(&self, credential: &Credential) -> Result<(), ScopeError> {
        if !self.0.same_issuer(credential) {
            return Err(ScopeError::Conflict);
        }
        self.0.check_fresh()?;
        if self.0.mode != credential.mode {
            return Err(ScopeError::Conflict);
        }
        Ok(())
    }
}
