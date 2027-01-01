use super::*;
use sha2::{Digest, Sha256};

impl Store {
    /// Register with Laravel's cache drivers. Each operation resolves the
    /// current durable revision. Raw package values use a different namespace.
    pub fn laravel_cache(&self) -> impl laravel::cache::Store + Clone + use<> {
        LaravelCache(Cache {
            class: "laravel-cache",
            ..self.cache()
        })
    }
}

#[derive(Clone)]
struct LaravelCache(Cache);

// Laravel keys include punctuation, prefixes and generated lock names.
fn key(name: &str) -> String {
    hex(&Sha256::digest(name.as_bytes()))
}

impl laravel::cache::Store for LaravelCache {
    async fn get(&self, name: &str) -> laravel::Result<Option<String>> {
        self.0.get(&key(name)).await
    }

    async fn put(&self, name: &str, value: String, ttl: Duration) -> laravel::Result<()> {
        self.0.put(&key(name), &value, None, ttl).await
    }

    async fn add(&self, name: &str, value: String, ttl: Duration) -> laravel::Result<bool> {
        self.compare_and_swap(name, None, value, ttl).await
    }

    async fn compare_and_swap(
        &self,
        name: &str,
        current: Option<&str>,
        new: String,
        ttl: Duration,
    ) -> laravel::Result<bool> {
        if new.len() > 8192 {
            return Err(denied());
        }
        let key = key(name);
        let until = expires(ttl)?;
        self.0
            .edit(|s| {
                if s.entries.get(&key).map(|e| e.value.as_str()) != current {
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

    async fn increment(&self, name: &str, by: i64) -> laravel::Result<Option<i64>> {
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

    async fn touch(&self, name: &str, ttl: Duration) -> laravel::Result<bool> {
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

    async fn forget(&self, name: &str) -> laravel::Result<bool> {
        self.0.delete(&key(name)).await
    }

    async fn flush(&self) -> laravel::Result<()> {
        self.0.clear(None).await
    }

    async fn acquire_lock(&self, name: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
        if owner.is_empty() || owner.len() > 512 {
            return Err(denied());
        }
        self.0.acquire(&key(name), owner, ttl).await
    }

    async fn release_lock(&self, name: &str, owner: &str) -> laravel::Result<bool> {
        self.0
            .unlock(&Lock {
                name: key(name),
                owner: owner.into(),
            })
            .await
    }

    async fn refresh_lock(&self, name: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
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

    async fn lock_owner(&self, name: &str) -> laravel::Result<Option<String>> {
        let key = key(name);
        self.0
            .edit(|s| Ok(s.locks.get(&key).map(|(owner, _)| owner.clone())))
            .await
    }
}
