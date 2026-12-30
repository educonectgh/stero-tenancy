//! One-use encrypted cookies backed by an atomic server-side stamp.
//! Mount after durable tenant admission and before user-dependent middleware.
use super::*;
use laravel::{
    crypt::Encrypter,
    http::{HeaderValue, Method, Middleware, Next, Request, Response, StatusCode, header},
};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use subtle::ConstantTimeEq;

/// Expose only to the authenticated frontend, for its X-CSRF-TOKEN header.
#[derive(Clone)]
pub struct CsrfToken(String);

impl CsrfToken {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Request extension for a logout route. The guard invalidates the rotated
/// stamp and expires the client cookie before returning the response.
#[derive(Clone, Default)]
pub struct SessionControl(Arc<AtomicBool>);
impl SessionControl {
    pub fn logout(&self) {
        self.0.store(true, Ordering::Release);
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Identity {
    Local { user: u64 },
    Shared { issuer: String, user: u64 },
}

/// Application-owned authentication boundary. Validate the local user in
/// the admitted tenant or a trusted central issuer and live membership.
/// Check the request's credential/guard and revocation on every request.
pub trait Membership: Send + Sync + 'static {
    fn allows(
        &self,
        request: &Request,
        tenant: &TenantId,
        identity: &Identity,
    ) -> impl Future<Output = laravel::Result<bool>> + Send;
}

#[derive(Serialize, Deserialize)]
struct Stamp {
    cookie: String,
    store: String,
    guard: String,
    tenant: Vec<u8>,
    revision: i64,
    identity: Identity,
    until: u64,
    nonce: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    csrf: Option<String>,
}

enum AuthenticationError {
    Session,
    Csrf,
}

type Active = BTreeMap<String, u64>;

/// Keep the issuer and the encryption key in trusted login code.
pub struct Sessions {
    store: Store,
    key: Encrypter,
    name: String,
    guard: String,
    issuer: Option<String>,
    ttl: Duration,
}

impl Sessions {
    pub fn new(
        store: Store,
        key: Encrypter,
        name: &str,
        guard: &str,
        issuer: Option<&str>,
        ttl: Duration,
    ) -> laravel::Result<Self> {
        store.registry().verifier()?.require_central()?;
        label(name)?;
        if !name.starts_with("__Host-") || name.len() == 7 {
            return Err(denied());
        }
        label(guard)?;
        if let Some(i) = issuer {
            label(i)?;
        }
        expires(ttl)?;
        Ok(Self {
            store,
            key,
            name: name.into(),
            guard: guard.into(),
            issuer: issuer.map(str::to_owned),
            ttl,
        })
    }

    fn accepts(&self, identity: &Identity) -> bool {
        match identity {
            Identity::Local { user } => *user != 0 && self.issuer.is_none(),
            Identity::Shared { issuer, user } => *user != 0 && self.issuer.as_ref() == Some(issuer),
        }
    }

    /// Call only after successful authentication. Never accept a caller's
    /// session ID. A separate login always starts with a fresh nonce.
    pub async fn issue(&self, identity: Identity) -> laravel::Result<String> {
        if !self.accepts(&identity) {
            return Err(denied());
        }
        let stamp = scoped(self.store.registry(), async |rev| {
            Ok(Stamp {
                cookie: self.name.clone(),
                store: self.store.binding().into(),
                guard: self.guard.clone(),
                tenant: rev.tenant_id().canonical_bytes(),
                revision: rev.number(),
                identity,
                until: expires(self.ttl)?,
                nonce: nonce()?,
                csrf: None,
            })
        })
        .await?;
        let cookie = self.key.encrypt(&stamp)?;
        if cookie.len() > 3800 {
            return Err(denied());
        }
        self.change(&stamp, None, true).await?;
        Ok(cookie)
    }

    fn open(&self, cookie: &str) -> laravel::Result<Stamp> {
        if cookie.len() > 3800 {
            return Err(denied());
        }
        let s: Stamp = self.key.decrypt(cookie).map_err(|_| denied())?;
        if s.cookie != self.name
            || s.store != self.store.binding()
            || s.guard != self.guard
            || !self.accepts(&s.identity)
            || s.until <= clock()?
        {
            return Err(denied());
        }
        Ok(s)
    }

    /// Identity hint only. A fresh grant and membership check are still required.
    pub async fn candidate(&self, cookie: &str) -> laravel::Result<TenantId> {
        let registry = self.store.registry();
        registry.verifier()?.require_central()?;
        let stamp = self.open(cookie)?;
        let id = TenantId::from_canonical_bytes(&stamp.tenant)?;
        let record = registry.get(&id).await?.ok_or_else(denied)?;
        if !record.is_active() || record.revision().number() != stamp.revision {
            return Err(denied());
        }
        Ok(id)
    }

    async fn require_stamp_scope(&self, s: &Stamp) -> laravel::Result<()> {
        scoped(self.store.registry(), async |rev| {
            if rev.tenant_id().canonical_bytes() != s.tenant || rev.number() != s.revision {
                return Err(denied());
            }
            Ok(())
        })
        .await
    }

    async fn change(&self, s: &Stamp, previous: Option<&str>, insert: bool) -> laravel::Result<()> {
        self.require_stamp_scope(s).await?;
        self.store
            .update("session", false, |active: &mut Active| {
                let now = clock()?;
                active.retain(|_, until| *until > now);
                if s.until <= now || previous.is_some_and(|old| active.remove(old) != Some(s.until))
                {
                    return Err(denied());
                }
                if insert && active.insert(s.nonce.clone(), s.until).is_some() {
                    return Err(denied());
                }
                Ok(())
            })
            .await
    }

    pub async fn end(&self, cookie: &str) -> laravel::Result<()> {
        let s = self.open(cookie)?;
        self.change(&s, Some(&s.nonce), false).await
    }

    /// Rotate atomically, without extending the original absolute expiry.
    /// A stale token cannot trigger even a tenant-local user lookup.
    pub async fn authenticate(
        &self,
        cookie: &str,
        request: &Request,
        policy: &impl Membership,
    ) -> laravel::Result<(Identity, String)> {
        let (identity, cookie, _) = self.rotate(self.open(cookie)?, request, policy).await?;
        Ok((identity, cookie))
    }

    async fn rotate(
        &self,
        mut s: Stamp,
        request: &Request,
        policy: &impl Membership,
    ) -> laravel::Result<(Identity, String, Option<CsrfToken>)> {
        let old = std::mem::replace(&mut s.nonce, nonce()?);
        self.change(&s, Some(&old), true).await?;
        let tenant = crate::current_tenant()?;
        if !policy.allows(request, &tenant, &s.identity).await? {
            self.change(&s, Some(&s.nonce), false).await?;
            return Err(denied());
        }
        scoped(self.store.registry(), async |_| Ok(())).await?;
        if s.until <= clock()? {
            return Err(denied());
        }
        let next = self.key.encrypt(&s)?;
        Ok((s.identity, next, s.csrf.map(CsrfToken)))
    }

    pub fn middleware<P: Membership>(self: Arc<Self>, policy: P) -> SessionGuard<P> {
        SessionGuard {
            sessions: self,
            policy,
            csrf: false,
        }
    }
}

pub struct SessionGuard<P> {
    sessions: Arc<Sessions>,
    policy: P,
    csrf: bool,
}
impl<P: Membership> SessionGuard<P> {
    /// Require a session-bound X-CSRF-TOKEN header for unsafe methods, even
    /// when browser fetch metadata reports the request as same-origin.
    pub fn protect_against_csrf(mut self) -> Self {
        self.csrf = true;
        self
    }

    fn cookie<'a>(&self, request: &'a Request) -> laravel::Result<&'a str> {
        let mut found = None;
        for header in request.headers().get_all(header::COOKIE) {
            for item in header.to_str()?.split(';') {
                let (name, value) = item.trim().split_once('=').ok_or_else(denied)?;
                if name == self.sessions.name && found.replace(value).is_some() {
                    return Err(denied());
                }
            }
        }
        found.ok_or_else(denied)
    }

    async fn authorize(
        &self,
        request: &Request,
    ) -> Result<(Identity, String, Option<CsrfToken>), AuthenticationError> {
        let mut stamp = self
            .cookie(request)
            .and_then(|value| self.sessions.open(value))
            .map_err(|_| AuthenticationError::Session)?;
        if self.csrf {
            if matches!(
                *request.method(),
                Method::GET | Method::HEAD | Method::OPTIONS
            ) {
                if stamp.csrf.is_none() {
                    stamp.csrf = Some(nonce().map_err(|_| AuthenticationError::Session)?);
                }
            } else {
                self.sessions
                    .require_stamp_scope(&stamp)
                    .await
                    .map_err(|_| AuthenticationError::Session)?;
                let mut headers = request.headers().get_all("x-csrf-token").iter();
                let valid = headers.next().is_some_and(|header| {
                    stamp
                        .csrf
                        .as_ref()
                        .is_some_and(|csrf| bool::from(csrf.as_bytes().ct_eq(header.as_bytes())))
                }) && headers.next().is_none();
                if !valid {
                    return Err(AuthenticationError::Csrf);
                }
            }
        }
        self.sessions
            .rotate(stamp, request, &self.policy)
            .await
            .map_err(|_| AuthenticationError::Session)
    }
}
impl<P: Membership> Middleware for SessionGuard<P> {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let mut response = match self.authorize(&request).await {
            Ok((identity, token, csrf))
                if request.extension::<Identity>().is_none()
                    && request.extension::<CsrfToken>().is_none() =>
            {
                let control = SessionControl::default();
                request.extensions_mut().insert(control.clone());
                request.extensions_mut().insert(identity);
                if self.csrf
                    && let Some(csrf) = csrf
                {
                    request.extensions_mut().insert(csrf);
                }
                let mut response = next.run(request).await;
                let value = if control.0.load(Ordering::Acquire) {
                    self.sessions.end(&token).await?;
                    "; Max-Age=0"
                } else {
                    &token
                };
                let mut header = HeaderValue::from_str(&format!(
                    "{}={value}; Path=/; Secure; HttpOnly; SameSite=Strict",
                    self.sessions.name
                ))?;
                header.set_sensitive(true);
                response.headers_mut().append(header::SET_COOKIE, header);
                response
            }
            Err(AuthenticationError::Csrf) => {
                let mut response = Response::new(StatusCode::FORBIDDEN);
                response
                    .headers_mut()
                    .insert("x-csrf-error", HeaderValue::from_static("token-mismatch"));
                response
            }
            _ => Response::new(StatusCode::UNAUTHORIZED),
        };
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok(response)
    }
}
