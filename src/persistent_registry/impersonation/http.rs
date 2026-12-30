//! Mount after durable admission and original-actor authentication.
//! The policy must independently verify both IDs and current permission.
use super::*;
use laravel::http::{HeaderValue, Middleware, Next, Request, Response, StatusCode, header};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const NAME: &str = "__Host-tenancy-actor";

/// Only the original actor and authorized target are exposed to handlers.
#[derive(Clone)]
pub struct ActingAs {
    pub actor: i64,
    pub user: i64,
    logout: Arc<AtomicBool>,
}
impl ActingAs {
    pub fn logout(&self) {
        self.logout.store(true, Ordering::Release);
    }
}

impl Secret {
    /// Call only with a successfully redeemed session on a trusted HTTPS response.
    pub fn session_cookie(&self) -> Result<HeaderValue> {
        cookie(&self.0)
    }
}
fn cookie(value: &str) -> Result<HeaderValue> {
    let mut h = HeaderValue::from_str(&format!(
        "{NAME}={value}; Path=/; Secure; HttpOnly; SameSite=Strict"
    ))?;
    h.set_sensitive(true);
    Ok(h)
}

pub struct ActorGuard<P> {
    registry: Arc<SqliteRegistry>,
    policy: P,
}
impl<P> ActorGuard<P>
where
    P: Fn(&Request, &RegistryRevision) -> Option<(i64, i64)> + Send + Sync + 'static,
{
    pub fn new(registry: Arc<SqliteRegistry>, policy: P) -> Self {
        Self { registry, policy }
    }

    async fn rotate(&self, request: &Request) -> Result<(ActingAs, Secret)> {
        let mut found = None;
        for header in request.headers().get_all(header::COOKIE) {
            for item in header.to_str()?.split(';') {
                let (key, value) = item.trim().split_once('=').ok_or(ScopeError::Conflict)?;
                if key == NAME && found.replace(value).is_some() {
                    return Err(ScopeError::Conflict.into());
                }
            }
        }
        let token = found
            .filter(|v| v.len() == 64)
            .ok_or(ScopeError::Conflict)?;
        if request.extension::<ActingAs>().is_some() {
            return Err(ScopeError::Conflict.into());
        }
        crate::scope::current_durable()?
            .ok_or(ScopeError::Conflict)?
            .resource(
                &crate::durable::RegistryHandle::Legacy(self.registry.clone()),
                async |revision| {
                    Ok(async {
                        let (actor, user) =
                            (self.policy)(request, revision).ok_or(ScopeError::Conflict)?;
                        let who = Subject {
                            owner: revision,
                            actor,
                            user,
                        };
                        let next = Secret::generate()?;
                        self.update(who, token, Some(&next)).await?;
                        Ok((
                            ActingAs {
                                actor,
                                user,
                                logout: Arc::default(),
                            },
                            next,
                        ))
                    }
                    .await)
                },
            )
            .await
    }

    async fn update(&self, who: Subject<'_>, token: &str, next: Option<&Secret>) -> Result<()> {
        let owner = self
            .registry
            .verifier()
            .snapshot_tenant(who.owner.tenant_id())?;
        self.registry.tenant_transaction(&owner,async |tx|{
            self.registry.actor_owner(tx,who).await?;
            let digest=Sha256::digest(token).to_vec();
            let count=if let Some(secret)=next {
                tx.query("UPDATE tenancy_actor_tokens SET digest=? WHERE digest=? AND identity=? AND revision=? AND actor=? AND subject=? AND session=1 AND expires>?")
                    .bind(Sha256::digest(secret.expose()).to_vec()).bind(digest).bind(who.owner.tenant_id().canonical_bytes()).bind(who.owner.number()).bind(who.actor).bind(who.user).bind(now()?).update().await?
            }else{
                tx.query("DELETE FROM tenancy_actor_tokens WHERE digest=? AND identity=? AND revision=? AND actor=? AND subject=? AND session=1")
                    .bind(digest).bind(who.owner.tenant_id().canonical_bytes()).bind(who.owner.number()).bind(who.actor).bind(who.user).delete().await?
            };
            if count!=1{return Err(ScopeError::Conflict.into())}
            audit(tx,who,if next.is_some(){"access"}else{"logout"}).await
        }).await
    }
}
impl<P> Middleware for ActorGuard<P>
where
    P: Fn(&Request, &RegistryRevision) -> Option<(i64, i64)> + Send + Sync + 'static,
{
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let mut response = match self.rotate(&request).await {
            Ok((identity, secret)) => {
                request.extensions_mut().insert(identity.clone());
                let mut response = next.run(request).await;
                let header = if identity.logout.load(Ordering::Acquire) {
                    crate::scope::current_durable()?
                        .ok_or(ScopeError::Conflict)?
                        .resource(
                            &crate::durable::RegistryHandle::Legacy(self.registry.clone()),
                            async |owner| {
                                Ok(self
                                    .update(
                                        Subject {
                                            owner,
                                            actor: identity.actor,
                                            user: identity.user,
                                        },
                                        secret.expose(),
                                        None,
                                    )
                                    .await)
                            },
                        )
                        .await?;
                    cookie("; Max-Age=0")?
                } else {
                    secret.session_cookie()?
                };
                response.headers_mut().append(header::SET_COOKIE, header);
                response
            }
            Err(_) => Response::new(StatusCode::UNAUTHORIZED),
        };
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        Ok(response)
    }
}
