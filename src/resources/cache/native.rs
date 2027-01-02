use super::*;
use sha2::{Digest, Sha256};

impl Store {
    /// A typed, guarded cache sharing Laravel's JSON encoding and the existing
    /// `laravel-cache` namespace. Every read (including misses) and write
    /// crosses the current durable execution boundary.
    ///
    /// Laravel Rust 0.7's repository can serve memoized reads before calling
    /// its store. This handle deliberately cannot be registered as a native
    /// cache driver until the framework offers a per-access authorization hook.
    ///
    /// ```compile_fail
    /// use stero_tenancy::resources::Store;
    /// fn register<S: laravel::cache::Store>(_store: S) {}
    /// fn unsafe_registration(store: &Store) {
    ///     register(store.tenant_cache());
    /// }
    /// ```
    pub fn tenant_cache(&self) -> TenantCache {
        TenantCache(Cache {
            class: "laravel-cache",
            ..self.cache()
        })
    }
}

#[derive(Clone)]
pub struct TenantCache(Cache);

// Laravel keys include punctuation, prefixes and generated lock names.
fn key(name: &str) -> String {
    hex(&Sha256::digest(name.as_bytes()))
}

impl TenantCache {
    pub async fn get<T: serde::de::DeserializeOwned>(
        &self,
        name: &str,
    ) -> laravel::Result<Option<T>> {
        self.0
            .get(&key(name))
            .await?
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(Into::into)
    }

    pub async fn get_many<T: serde::de::DeserializeOwned>(
        &self,
        names: &[&str],
    ) -> laravel::Result<Vec<Option<T>>> {
        if names.len() > 128 {
            return Err(denied());
        }
        let keys: Vec<_> = names.iter().map(|name| key(name)).collect();
        let keys: Vec<_> = keys.iter().map(String::as_str).collect();
        self.0
            .get_many(&keys)
            .await?
            .into_iter()
            .map(|value| {
                value
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()
                    .map_err(Into::into)
            })
            .collect()
    }

    pub async fn has(&self, name: &str) -> laravel::Result<bool> {
        Ok(self.0.get(&key(name)).await?.is_some())
    }

    pub async fn put<T: Serialize>(
        &self,
        name: &str,
        value: T,
        ttl: Duration,
    ) -> laravel::Result<()> {
        self.0
            .put(&key(name), &serde_json::to_string(&value)?, None, ttl)
            .await
    }

    pub async fn add<T: Serialize>(
        &self,
        name: &str,
        value: T,
        ttl: Duration,
    ) -> laravel::Result<bool> {
        self.compare_and_swap(name, None, value, ttl).await
    }

    pub async fn compare_and_swap<T: Serialize>(
        &self,
        name: &str,
        current: Option<&T>,
        new: T,
        ttl: Duration,
    ) -> laravel::Result<bool> {
        let new = serde_json::to_string(&new)?;
        let current = current.map(serde_json::to_value).transpose()?;
        if new.len() > 8192 {
            return Err(denied());
        }
        let key = key(name);
        let until = expires(ttl)?;
        self.0
            .edit(|s| {
                let stored = s
                    .entries
                    .get(&key)
                    .map(|entry| serde_json::from_str::<serde_json::Value>(&entry.value))
                    .transpose()?;
                if stored != current {
                    return Ok(false);
                }
                s.entries.insert(
                    key.clone(),
                    Entry {
                        value: new.clone(),
                        until,
                        tag: None,
                    },
                );
                Ok(true)
            })
            .await
    }

    pub async fn increment(&self, name: &str, by: i64) -> laravel::Result<Option<i64>> {
        let key = key(name);
        self.0
            .edit(|s| {
                let Some(entry) = s.entries.get_mut(&key) else {
                    return Ok(None);
                };
                let value = entry
                    .value
                    .parse::<i64>()?
                    .checked_add(by)
                    .ok_or_else(denied)?;
                entry.value = value.to_string();
                Ok(Some(value))
            })
            .await
    }

    pub async fn touch(&self, name: &str, ttl: Duration) -> laravel::Result<bool> {
        let key = key(name);
        self.0
            .edit(|s| {
                let Some(entry) = s.entries.get_mut(&key) else {
                    return Ok(false);
                };
                entry.until = expires(ttl)?;
                Ok(true)
            })
            .await
    }

    pub async fn forget(&self, name: &str) -> laravel::Result<bool> {
        self.0.delete(&key(name)).await
    }

    pub async fn flush(&self) -> laravel::Result<()> {
        self.0.clear(None).await
    }

    pub async fn acquire_lock(
        &self,
        name: &str,
        owner: &str,
        ttl: Duration,
    ) -> laravel::Result<bool> {
        if owner.is_empty() || owner.len() > 512 {
            return Err(denied());
        }
        self.0.acquire(&key(name), owner, ttl).await
    }

    pub async fn release_lock(&self, name: &str, owner: &str) -> laravel::Result<bool> {
        self.0
            .unlock(&Lock {
                name: key(name),
                owner: owner.into(),
            })
            .await
    }

    pub async fn refresh_lock(
        &self,
        name: &str,
        owner: &str,
        ttl: Duration,
    ) -> laravel::Result<bool> {
        let key = key(name);
        self.0
            .edit(|s| {
                let Some((_, until)) = s.locks.get_mut(&key).filter(|(held, _)| held == owner)
                else {
                    return Ok(false);
                };
                *until = expires(ttl)?;
                Ok(true)
            })
            .await
    }

    pub async fn lock_owner(&self, name: &str) -> laravel::Result<Option<String>> {
        let key = key(name);
        self.0
            .edit(|s| Ok(s.locks.get(&key).map(|(owner, _)| owner.clone())))
            .await
    }
}
