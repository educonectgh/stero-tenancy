//! Opaque bearer credentials for Laravel request guards after durable admission.
use super::{Identity, Membership, Store, clock, denied, expires, hex, label, nonce};
use laravel::http::{Request, header};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, time::Duration};

#[derive(Serialize, Deserialize)]
struct Credential {
    identity: Identity,
    until: u64,
}

type Active = BTreeMap<String, Credential>;

pub struct Tokens {
    store: Store,
    namespace: String,
    issuer: String,
    ttl: Duration,
}

impl Tokens {
    pub fn new(
        store: Store,
        issuer: &str,
        audience: &str,
        guard: &str,
        ttl: Duration,
    ) -> laravel::Result<Self> {
        store.registry().verifier()?.require_central()?;
        for value in [issuer, audience, guard] {
            label(value)?;
        }
        expires(ttl)?;
        Ok(Self {
            store,
            namespace: format!("token:{issuer}:{audience}:{guard}"),
            issuer: issuer.into(),
            ttl,
        })
    }

    /// Issue only after application authentication and token issuance policy.
    pub async fn issue(&self, identity: Identity) -> laravel::Result<String> {
        match &identity {
            Identity::Local { user } if *user != 0 => {}
            Identity::Shared { issuer, user } if *user != 0 && issuer == &self.issuer => {}
            _ => return Err(denied()),
        }
        let token = nonce()?;
        let key = digest(&token)?;
        let until = expires(self.ttl)?;
        self.store
            .update(&self.namespace, false, |active: &mut Active| {
                let now = clock()?;
                active.retain(|_, row| row.until > now);
                if until <= now || active.contains_key(&key) {
                    return Err(denied());
                }
                active.insert(
                    key.clone(),
                    Credential {
                        identity: identity.clone(),
                        until,
                    },
                );
                Ok(())
            })
            .await?;
        Ok(token)
    }

    /// Revoke an exact token in the admitted tenant, after application policy.
    pub async fn revoke(&self, token: &str) -> laravel::Result<bool> {
        let key = digest(token)?;
        self.store
            .update(&self.namespace, false, |active: &mut Active| {
                Ok(active.remove(&key).is_some())
            })
            .await
    }

    async fn lookup(&self, key: &str) -> laravel::Result<Option<Identity>> {
        self.store
            .read(&self.namespace, |active: Active| {
                let now = clock()?;
                Ok(active
                    .get(key)
                    .filter(|row| row.until > now)
                    .map(|row| row.identity.clone()))
            })
            .await
    }

    /// Resolve an Authorization bearer within the already authorized tenant.
    /// An application RequestGuard maps this identity to its native user type.
    pub async fn authenticate(
        &self,
        request: &Request,
        policy: &impl Membership,
    ) -> laravel::Result<Option<Identity>> {
        let mut headers = request.headers().get_all(header::AUTHORIZATION).iter();
        if headers.next().is_none() || headers.next().is_some() {
            return Ok(None);
        }
        let Some(key) = request.bearer_token().and_then(|token| digest(token).ok()) else {
            return Ok(None);
        };
        let Some(identity) = self.lookup(&key).await? else {
            return Ok(None);
        };
        let tenant = crate::current_tenant()?;
        if !policy.allows(request, &tenant, &identity).await? {
            return Ok(None);
        }
        // Membership may await. Recheck revocation, expiry and durable scope
        // immediately before returning an authenticated identity.
        Ok(self
            .lookup(&key)
            .await?
            .filter(|current| current == &identity))
    }
}

fn digest(token: &str) -> laravel::Result<String> {
    if token.len() != 48
        || !token
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(denied());
    }
    Ok(hex(&Sha256::digest(token.as_bytes())))
}
