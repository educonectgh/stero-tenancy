use super::*;
use crate::persistent_registry::RegistryRecord;
use std::collections::BTreeMap;

mod native;
pub use native::TenantCache;

#[derive(Default, Serialize, Deserialize)]
struct State {
    entries: BTreeMap<String, Entry>,
    locks: BTreeMap<String, (String, u64)>,
    limits: BTreeMap<String, (u32, u64)>,
    flags: BTreeMap<String, bool>,
}
#[derive(Serialize, Deserialize)]
struct Entry {
    value: String,
    tag: Option<String>,
    until: u64,
}

#[derive(Clone)]
pub struct Cache {
    store: Store,
    central: bool,
    class: &'static str,
}
pub struct Lock {
    name: String,
    owner: String,
}

impl Store {
    pub fn cache(&self) -> Cache {
        Cache {
            store: self.clone(),
            central: false,
            class: "cache",
        }
    }
    pub fn global(&self) -> Cache {
        Cache {
            store: self.clone(),
            central: true,
            class: "cache",
        }
    }
}
impl Cache {
    async fn edit<T>(&self, work: impl Fn(&mut State) -> laravel::Result<T>) -> laravel::Result<T> {
        self.store
            .update(self.class, self.central, |s: &mut State| {
                let now = clock()?;
                s.entries.retain(|_, entry| entry.until > now);
                s.locks.retain(|_, (_, until)| *until > now);
                s.limits.retain(|_, (_, until)| *until > now);
                work(s)
            })
            .await
    }
    pub async fn get(&self, key: &str) -> laravel::Result<Option<String>> {
        label(key)?;
        self.edit(|s| Ok(s.entries.get(key).map(|e| e.value.clone())))
            .await
    }
    /// Return the winning memo when concurrent callers offer different values.
    /// The supplied value is computed outside the store and may be discarded.
    pub async fn remember(&self, key: &str, value: &str, ttl: Duration) -> laravel::Result<String> {
        label(key)?;
        if value.len() > 8192 {
            return Err(denied());
        }
        let until = expires(ttl)?;
        self.edit(|s| {
            let entry = s.entries.entry(key.into()).or_insert_with(|| Entry {
                value: value.into(),
                tag: None,
                until,
            });
            Ok(entry.value.clone())
        })
        .await
    }
    pub async fn get_many(&self, keys: &[&str]) -> laravel::Result<Vec<Option<String>>> {
        if keys.len() > 128 {
            return Err(denied());
        }
        self.edit(|s| {
            keys.iter()
                .map(|key| {
                    label(key)?;
                    Ok(s.entries.get(*key).map(|e| e.value.clone()))
                })
                .collect()
        })
        .await
    }
    pub async fn put(
        &self,
        key: &str,
        value: &str,
        tag: Option<&str>,
        ttl: Duration,
    ) -> laravel::Result<()> {
        self.put_many(&[(key, value)], tag, ttl).await
    }
    pub async fn put_many(
        &self,
        pairs: &[(&str, &str)],
        tag: Option<&str>,
        ttl: Duration,
    ) -> laravel::Result<()> {
        if let Some(t) = tag {
            label(t)?;
        }
        if pairs.len() > 128 {
            return Err(denied());
        }
        let until = expires(ttl)?;
        self.edit(|s| {
            for &(key, value) in pairs {
                label(key)?;
                if value.len() > 8192 {
                    return Err(denied());
                }
                s.entries.insert(
                    key.into(),
                    Entry {
                        value: value.into(),
                        tag: tag.map(str::to_owned),
                        until,
                    },
                );
            }
            Ok(())
        })
        .await
    }
    /// Compare the stored value, preserving tag and expiry.
    pub async fn compare_exchange(
        &self,
        key: &str,
        expected: &str,
        replacement: &str,
    ) -> laravel::Result<bool> {
        label(key)?;
        if replacement.len() > 8192 {
            return Err(denied());
        }
        self.edit(|s| {
            if let Some(e) = s.entries.get_mut(key)
                && e.value == expected
            {
                e.value = replacement.into();
                return Ok(true);
            }
            Ok(false)
        })
        .await
    }
    pub async fn delete(&self, key: &str) -> laravel::Result<bool> {
        label(key)?;
        self.edit(|s| Ok(s.entries.remove(key).is_some())).await
    }
    /// Cache clearing never breaks mutual exclusion or resets quotas.
    pub async fn clear(&self, tag: Option<&str>) -> laravel::Result<()> {
        if let Some(t) = tag {
            label(t)?;
        }
        self.edit(|s| {
            s.entries
                .retain(|_, e| tag.is_some() && e.tag.as_deref() != tag);
            Ok(())
        })
        .await
    }
    pub async fn lock(&self, key: &str, ttl: Duration) -> laravel::Result<Option<Lock>> {
        label(key)?;
        let owner = nonce()?;
        Ok(self.acquire(key, &owner, ttl).await?.then(|| Lock {
            name: key.into(),
            owner,
        }))
    }
    async fn acquire(&self, key: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
        self.edit(|s| {
            if s.locks.contains_key(key) {
                return Ok(false);
            }
            s.locks.insert(key.into(), (owner.into(), expires(ttl)?));
            Ok(true)
        })
        .await
    }
    pub async fn unlock(&self, lock: &Lock) -> laravel::Result<bool> {
        self.edit(|s| {
            if s.locks
                .get(&lock.name)
                .is_some_and(|(token, _)| token == &lock.owner)
            {
                s.locks.remove(&lock.name);
                return Ok(true);
            }
            Ok(false)
        })
        .await
    }
    pub async fn allow(&self, key: &str, quota: u32, window: Duration) -> laravel::Result<bool> {
        label(key)?;
        self.edit(|s| {
            let (count, _) = s.limits.entry(key.into()).or_insert((0, expires(window)?));
            if *count >= quota {
                return Ok(false);
            }
            *count += 1;
            Ok(true)
        })
        .await
    }
    pub async fn reset_limit(&self, key: &str) -> laravel::Result<()> {
        label(key)?;
        self.edit(|s| {
            s.limits.remove(key);
            Ok(())
        })
        .await
    }
    pub async fn set_flag(&self, key: &str, on: bool) -> laravel::Result<()> {
        label(key)?;
        self.edit(|s| {
            s.flags.insert(key.into(), on);
            Ok(())
        })
        .await
    }
    pub async fn flag(&self, key: &str) -> laravel::Result<bool> {
        label(key)?;
        self.edit(|s| Ok(s.flags.get(key).copied().unwrap_or(false)))
            .await
    }
}

type Domains = BTreeMap<String, (Vec<u8>, i64, u64)>;
pub struct Resolver {
    store: Store,
    ttl: Duration,
}
impl Resolver {
    pub fn new(store: Store, ttl: Duration) -> laravel::Result<Self> {
        expires(ttl)?;
        store.registry().verifier()?.require_central()?;
        Ok(Self { store, ttl })
    }

    /// A domain transfer bumps both owners. A hit avoids the domain join,
    /// but still requires a live read of the authoritative registry revision.
    pub async fn resolve(&self, host: &str) -> laravel::Result<Option<RegistryRecord>> {
        let registry = self.store.registry();
        registry.verifier()?.require_central()?;
        if host.len() > 253 {
            return Err(denied());
        }
        let name = host.to_ascii_lowercase();
        let hit = self
            .store
            .update("resolver", true, |map: &mut Domains| {
                let now = clock()?;
                map.retain(|_, (_, _, end)| *end > now);
                Ok(map.get(&name).cloned())
            })
            .await?;
        if let Some((id, rev, _)) = hit {
            let tenant = TenantId::from_canonical_bytes(&id)?;
            if let Some(record) = registry.get(&tenant).await?
                && record.is_active()
                && record.revision().number() == rev
                && registry.domains(record.revision()).await?.contains(&name)
            {
                return Ok(Some(record));
            }
        }
        let result = registry.resolve_domain(&name).await?;
        self.store
            .update("resolver", true, |map: &mut Domains| {
                map.remove(&name);
                if let Some(record) = &result {
                    map.insert(
                        name.clone(),
                        (
                            record.tenant_id().canonical_bytes(),
                            record.revision().number(),
                            expires(self.ttl)?,
                        ),
                    );
                }
                Ok(())
            })
            .await?;
        Ok(result)
    }
}
