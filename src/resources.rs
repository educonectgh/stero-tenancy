//! Operations obtain a fresh lease for the current durable tenant. A central
//! resource is a distinct explicit handle, never an automatic fallback.
#[cfg(feature = "sqlite")]
use crate::persistent_registry::SqliteRegistry;
use crate::{
    ScopeError, TenantId, durable::RegistryHandle, persistent_registry::RegistryRevision,
    scope::current_durable,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod cache;
mod delivery;
pub use delivery::Delivery;
mod access;
#[cfg(unix)]
pub use access::Media;
pub use access::{Permissions, RequirePermission};
#[cfg(unix)]
mod disk;
pub mod monitoring;
#[cfg(unix)]
pub use disk::{AssetPolicy, Disk};
mod session;
mod store;
mod tokens;
pub use cache::{Cache, Lock, Resolver, TenantCache};
pub use session::{
    CsrfToken, Identity, Membership, SessionControl, SessionGuard, SessionUser, Sessions,
    TenantSessionGuard,
};
pub use store::Store;
pub use tokens::Tokens;

impl crate::TenancyManager {
    pub fn monitor(&self) -> laravel::Result<monitoring::Monitor> {
        monitoring::Monitor::bound_new(self.runtime().registry().clone())
    }

    pub fn delivery(
        &self,
        routes: Vec<(RegistryRevision, String, String)>,
    ) -> laravel::Result<Delivery> {
        Delivery::bound_new(self.runtime().registry().clone(), routes)
    }

    pub fn preferences(
        &self,
        profiles: HashMap<TenantId, Preferences>,
        sink: impl Fn(LogEvent) + Send + Sync + 'static,
    ) -> laravel::Result<Context> {
        Context::bound_new(self.runtime().registry().clone(), profiles, sink)
    }

    #[cfg(feature = "sqlite")]
    pub async fn sqlite_store(
        &self,
        name: &str,
        file: &std::path::Path,
        owner: Option<TenantId>,
    ) -> laravel::Result<Store> {
        Store::bound_sqlite(self.runtime().registry().clone(), name, file, owner).await
    }

    #[cfg(feature = "redis")]
    pub fn redis_store(
        &self,
        manager: &laravel::redis::RedisManager,
        connection: &str,
    ) -> laravel::Result<Store> {
        Store::bound_redis(self.runtime().registry().clone(), manager, connection)
    }
}

fn denied() -> laravel::Error {
    ScopeError::Conflict.into()
}
fn label(s: &str) -> laravel::Result<()> {
    if s.is_empty()
        || s.len() > 64
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        return Err(denied());
    }
    Ok(())
}
fn clock() -> laravel::Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
fn expires(ttl: Duration) -> laravel::Result<u64> {
    if ttl.as_secs() == 0 || ttl.as_secs() > 86400 * 30 {
        return Err(denied());
    }
    clock()?
        .checked_add(ttl.as_millis().try_into()?)
        .ok_or_else(denied)
}
fn nonce() -> laravel::Result<String> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).map_err(|_| denied())?;
    Ok(hex(&bytes))
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").expect("string write");
    }
    out
}

async fn scoped<T>(
    registry: &RegistryHandle,
    work: impl AsyncFnOnce(&RegistryRevision) -> laravel::Result<T>,
) -> laravel::Result<T> {
    scoped_operation(registry, async |revision| Ok(work(revision).await)).await
}

async fn scoped_operation<T>(
    registry: &RegistryHandle,
    work: impl AsyncFnOnce(&RegistryRevision) -> laravel::Result<laravel::Result<T>>,
) -> laravel::Result<T> {
    current_durable()?
        .ok_or_else(denied)?
        .resource(registry, work)
        .await
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    pub locale: String,
    pub timezone: String,
    pub profile: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Channel {
    Http,
    Worker,
    Storage,
    Authentication,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Outcome {
    Success,
    Denied,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LogEvent {
    pub channel: Channel,
    pub tenant_tag: Option<u64>,
    pub outcome: Outcome,
}

pub struct Context {
    registry: RegistryHandle,
    profiles: HashMap<TenantId, Preferences>,
    sink: Box<dyn Fn(LogEvent) + Send + Sync>,
}

impl Context {
    /// Configure a trusted, immutable profile map. The log sink receives
    /// only fixed enums and the issuer's opaque correlation tag.
    #[cfg(feature = "sqlite")]
    pub fn new(
        registry: Arc<SqliteRegistry>,
        profiles: HashMap<TenantId, Preferences>,
        sink: impl Fn(LogEvent) + Send + Sync + 'static,
    ) -> laravel::Result<Self> {
        Self::bound_new(RegistryHandle::Legacy(registry), profiles, sink)
    }
    pub(crate) fn bound_new(
        registry: RegistryHandle,
        profiles: HashMap<TenantId, Preferences>,
        sink: impl Fn(LogEvent) + Send + Sync + 'static,
    ) -> laravel::Result<Self> {
        registry.verifier()?.require_central()?;
        for p in profiles.values() {
            label(&p.locale)?;
            label(&p.profile)?;
            if p.timezone.len() > 128 {
                return Err(denied());
            }
            for part in p.timezone.split('/') {
                label(part)?;
            }
        }
        Ok(Self {
            registry,
            profiles,
            sink: Box::new(sink),
        })
    }
    pub async fn preferences(&self) -> laravel::Result<Preferences> {
        scoped(&self.registry, async |revision| {
            self.profiles
                .get(revision.tenant_id())
                .cloned()
                .ok_or_else(denied)
        })
        .await
    }
    pub async fn log(&self, channel: Channel, outcome: Outcome) -> laravel::Result<()> {
        scoped(&self.registry, async |revision| {
            (self.sink)(LogEvent {
                channel,
                tenant_tag: Some(self.registry.verifier()?.tag(revision.tenant_id())),
                outcome,
            });
            Ok(())
        })
        .await
    }
    pub fn log_central(&self, channel: Channel, outcome: Outcome) -> laravel::Result<()> {
        self.registry.verifier()?.require_central()?;
        (self.sink)(LogEvent {
            channel,
            tenant_tag: None,
            outcome,
        });
        Ok(())
    }
}

/// Install on an empty SQLite database only. A reopen must prove the same
/// logical purpose, registry and physical placement before the adapter runs.
#[cfg(feature = "sqlite")]
pub(crate) async fn bind_file(
    conn: &laravel::db::Connection,
    binding: &str,
    install: impl AsyncFnOnce(&mut laravel::db::Transaction<'_>) -> laravel::Result<()>,
) -> laravel::Result<()> {
    conn.transaction(async |tx| {
        let objects = tx
            .query("SELECT COUNT(*) FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'")
            .scalar::<i64>()
            .await?
            .ok_or_else(denied)?;
        if objects == 0 {
            tx.query(
                "CREATE TABLE tenancy_binding (
                id INTEGER PRIMARY KEY CHECK(id=1), binding TEXT NOT NULL
            )",
            )
            .statement()
            .await?;
            tx.query("INSERT INTO tenancy_binding VALUES (1,?)")
                .bind(binding)
                .statement()
                .await?;
            install(tx).await?;
        }
        let actual = tx
            .query("SELECT binding FROM tenancy_binding WHERE id=1")
            .scalar::<String>()
            .await?;
        if actual.as_deref() != Some(binding) {
            return Err(denied());
        }
        Ok(())
    })
    .await
}
