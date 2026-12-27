//! Authenticated, tenant-bound fields for application-owned central storage.
use crate::{AuthorityVerifier, ScopeError, TenantId, audit::Action};
use laravel::crypt::{Cipher, Encrypter};
use std::fmt;

/// Explicit separation prevents using a credential reference as profile data.
#[derive(Clone, Copy)]
pub enum Field {
    Attributes,
    CredentialReference,
}
impl Field {
    fn purpose(self) -> &'static str {
        match self {
            Self::Attributes => "tenancy.attributes.v1",
            Self::CredentialReference => "tenancy.credential-ref.v1",
        }
    }
}

/// Plaintext is deliberately neither serializable nor printable.
///
/// ```compile_fail
/// use rust_tenancy_lab::secrets::Plaintext;
/// fn job_payload(field: &Plaintext) {
///     let _ = serde_json::to_string(field);
/// }
/// ```
pub struct Plaintext(String);
impl Plaintext {
    pub fn expose(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for Plaintext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Plaintext([redacted])")
    }
}

/// Keep this capability in trusted central policy. Never serialize key material.
pub struct Vault {
    verifier: AuthorityVerifier,
    active: Encrypter,
    previous: Option<Encrypter>,
}
impl Vault {
    /// Use dedicated application keys. A previous key is read-only during rotation.
    pub fn new(
        verifier: AuthorityVerifier,
        key: &[u8],
        previous: Option<&[u8]>,
    ) -> laravel::Result<Self> {
        let parse = |key: &[u8]| {
            Encrypter::new(key, Cipher::Aes256Gcm).map_err(|_| ScopeError::Unavailable)
        };
        Ok(Self {
            verifier,
            active: parse(key)?,
            previous: previous.map(parse).transpose()?,
        })
    }
    fn central<T>(
        &self,
        id: &TenantId,
        operation: impl FnOnce() -> Option<T>,
    ) -> laravel::Result<T> {
        let attempt = self.verifier.attempt(Action::Secrets, Some(id), None);
        let result = self
            .verifier
            .require_central()
            .and_then(|_| operation().ok_or(ScopeError::Conflict));
        attempt.finish(result.map_err(Into::into))
    }
    /// Persist only the returned opaque envelope. Do not send secret fields to jobs.
    pub fn seal(&self, id: &TenantId, field: Field, value: &str) -> laravel::Result<String> {
        self.central(id, || {
            if value.is_empty() || value.len() > 8192 {
                return None;
            }
            self.active
                .encrypt((field.purpose(), id.canonical_bytes(), value))
                .ok()
        })
    }
    pub fn open(&self, id: &TenantId, field: Field, envelope: &str) -> laravel::Result<Plaintext> {
        self.central(id, || {
            if envelope.len() > 131072 {
                return None;
            }
            let (purpose, owner, value): (String, Vec<u8>, String) = std::iter::once(&self.active)
                .chain(self.previous.iter())
                .find_map(|key| key.decrypt(envelope).ok())?;
            (purpose == field.purpose() && owner == id.canonical_bytes())
                .then_some(Plaintext(value))
        })
    }
    pub fn rewrap(&self, id: &TenantId, field: Field, envelope: &str) -> laravel::Result<String> {
        self.seal(id, field, self.open(id, field, envelope)?.expose())
    }
}
