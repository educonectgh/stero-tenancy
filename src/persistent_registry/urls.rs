#[cfg(feature = "sqlite")]
use super::SqliteRegistry;
use super::{RegistryRevision, native::NativeRegistry};
use crate::{ScopeError, resources::hex};
use laravel::crypt::Encrypter;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn time() -> laravel::Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

// Keep both registry APIs inherent and their ticket formats identical.
macro_rules! registry_urls {
    ($registry:ty, $domains:ident) => {
        impl $registry {
            /// Central policy supplies the approved, current revision. Only a single
            /// registered HTTPS host can be inferred without a request context.
            pub async fn background_url(
                &self,
                owner: &RegistryRevision,
                path: &str,
            ) -> laravel::Result<String> {
                background_url(&self.domains(owner).await?, path)
            }

            /// Accept only a registered destination and an application-approved
            /// literal path. The only forwarded query is a bounded page number.
            pub async fn redirect_url(
                &self,
                owner: &RegistryRevision,
                host: &str,
                relative: &str,
                allowed: &[&str],
            ) -> laravel::Result<String> {
                let (path, query) = relative
                    .split_once('?')
                    .map_or((relative, None), |(p, q)| (p, Some(q)));
                if !safe_path(path)
                    || !allowed.contains(&path)
                    || query.is_some_and(|q| {
                        !q.strip_prefix("page=").is_some_and(|s| {
                            s.len() <= 6
                                && s.bytes().all(|b| b.is_ascii_digit())
                                && !s.is_empty()
                                && !s.starts_with('0')
                        })
                    })
                    || !self.domains(owner).await?.iter().any(|h| h == host)
                {
                    return Err(ScopeError::Conflict.into());
                }
                Ok(format!("https://{host}{relative}"))
            }

            /// Resolve an application route using Laravel's own router. Only a
            /// path on the configured origin is eligible for tenant hosting.
            pub async fn tenant_route<H: laravel::routing::RouteHandler<T>, T>(
                &self,
                owner: &RegistryRevision,
                handler: H,
                params: impl laravel::url::RouteParams,
            ) -> laravel::Result<String> {
                self.background_url(owner, &route_path(handler, params)?)
                    .await
            }

            /// Sign the final tenant URL, never rewrite an already signed URL.
            pub async fn temporary_route<H: laravel::routing::RouteHandler<T>, T>(
                &self,
                owner: &RegistryRevision,
                handler: H,
                params: impl laravel::url::RouteParams,
                key: &Encrypter,
                ttl: Duration,
            ) -> laravel::Result<String> {
                self.temporary_url(owner, &route_path(handler, params)?, key, ttl)
                    .await
            }

            pub async fn current_url(&self, path: &str) -> laravel::Result<String> {
                let execution = crate::scope::current_durable()?.ok_or(ScopeError::Missing)?;
                background_url(&execution.$domains(self).await?, path)
            }

            /// Use a dedicated application key. Never treat a URL as membership.
            pub async fn temporary_url(
                &self,
                owner: &RegistryRevision,
                path: &str,
                key: &Encrypter,
                ttl: Duration,
            ) -> laravel::Result<String> {
                if ttl.as_secs() == 0 || ttl > Duration::from_secs(3600) {
                    return Err(ScopeError::Conflict.into());
                }
                let origin = self.background_url(owner, path).await?;
                let url = format!(
                    "{origin}?tenant={}&expires={}",
                    hex(&owner.tenant_id().canonical_bytes()),
                    time()? + ttl.as_secs()
                );
                let proof = key.encrypt(("route-v1", self.store_id(), owner.number(), &url))?;
                Ok(format!("{url}&proof={}", hex(proof.as_bytes())))
            }

            pub async fn verify_url(
                &self,
                owner: &RegistryRevision,
                path: &str,
                key: &Encrypter,
                url: &str,
            ) -> laravel::Result<()> {
                let origin = self.background_url(owner, path).await?;
                let (base, proof) = url.split_once("&proof=").ok_or(ScopeError::Conflict)?;
                let prefix = format!(
                    "{origin}?tenant={}&expires=",
                    hex(&owner.tenant_id().canonical_bytes())
                );
                let deadline = base
                    .strip_prefix(&prefix)
                    .and_then(|s| s.parse::<u64>().ok())
                    .ok_or(ScopeError::Conflict)?;
                if deadline <= time()?
                    || proof.len() > 16384
                    || !proof.len().is_multiple_of(2)
                    || !proof
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return Err(ScopeError::Conflict.into());
                }
                let data = (0..proof.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&proof[i..i + 2], 16))
                    .collect::<Result<Vec<_>, _>>()?;
                let (kind, store, revision, signed): (String, String, i64, String) = key
                    .decrypt(std::str::from_utf8(&data)?)
                    .map_err(|_| ScopeError::Conflict)?;
                if kind != "route-v1"
                    || store != self.store_id()
                    || revision != owner.number()
                    || signed != base
                {
                    return Err(ScopeError::Conflict.into());
                }
                Ok(())
            }

            /// Resolve a public Vite production manifest entry. The application
            /// supplies the pinned manifest, never an HTTP-selected asset origin.
            pub async fn vite_asset(
                &self,
                owner: &RegistryRevision,
                manifest: &serde_json::Value,
                entry: &str,
            ) -> laravel::Result<String> {
                let file = vite_file(manifest, entry)?;
                let root = self.background_url(owner, "/build/assets").await?;
                Ok(format!("{root}/{file}"))
            }

            /// Resolve a trusted production manifest entry for the admitted tenant.
            /// The request cannot select an asset origin, tenant or registry revision.
            pub async fn current_vite_asset(
                &self,
                manifest: &serde_json::Value,
                entry: &str,
            ) -> laravel::Result<String> {
                let file = vite_file(manifest, entry)?;
                let root = self.current_url("/build/assets").await?;
                Ok(format!("{root}/{file}"))
            }
        }
    };
}

registry_urls!(NativeRegistry, native_domains);
#[cfg(feature = "sqlite")]
registry_urls!(SqliteRegistry, domains);

fn route_path<H: laravel::routing::RouteHandler<T>, T>(
    handler: H,
    params: impl laravel::url::RouteParams,
) -> laravel::Result<String> {
    laravel::context::Context::current().ok_or(ScopeError::Missing)?;
    let url = laravel::url::route(handler, params)?;
    let origin = laravel::url::to("/");
    let path = url.strip_prefix(&origin).ok_or(ScopeError::Conflict)?;
    Ok(if path.is_empty() { "/" } else { path }.to_owned())
}

fn vite_file<'a>(manifest: &'a serde_json::Value, entry: &str) -> laravel::Result<&'a str> {
    let record = manifest.get(entry).ok_or(ScopeError::Conflict)?;
    if record.get("isEntry").and_then(|v| v.as_bool()) != Some(true) {
        return Err(ScopeError::Conflict.into());
    }
    let file = record
        .get("file")
        .and_then(|v| v.as_str())
        .and_then(|s| s.strip_prefix("assets/"))
        .ok_or(ScopeError::Conflict)?;
    let stem = file
        .strip_suffix(".js")
        .or_else(|| file.strip_suffix(".css"))
        .ok_or(ScopeError::Conflict)?;
    if !stem
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || !stem
            .rsplit_once('-')
            .is_some_and(|(name, hash)| !name.is_empty() && hash.len() >= 8)
    {
        return Err(ScopeError::Conflict.into());
    }
    Ok(file)
}

fn safe_path(path: &str) -> bool {
    path == "/"
        || path.strip_prefix('/').is_some_and(|tail| {
            tail.split('/').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
        })
}

pub(crate) fn background_url(hosts: &[String], path: &str) -> laravel::Result<String> {
    if !safe_path(path) {
        return Err(ScopeError::Conflict.into());
    }
    let [host] = hosts else {
        return Err(ScopeError::Conflict.into());
    };
    Ok(format!("https://{host}{path}"))
}
