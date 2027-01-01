use super::*;
use crate::{database::events::DatabaseChange, persistent_registry::DatabaseOperation};

#[cfg(feature = "sqlite")]
use crate::{Authority, resources::Disk, run_central};
#[cfg(feature = "sqlite")]
use laravel::schedule::Schedule;

#[cfg(feature = "sqlite")]
mod cleanup;
#[cfg(feature = "sqlite")]
mod fresh;
#[cfg(feature = "sqlite")]
pub use fresh::{CentralFresh, FreshResult};
mod native;
#[cfg(feature = "sqlite")]
mod selection;
#[cfg(feature = "sqlite")]
mod sqlite;
#[cfg(feature = "sqlite")]
pub use cleanup::{Pending, PendingState, Purge};
pub use native::NativeMaintenance;
pub use native::NativePool;
#[cfg(feature = "sqlite")]
pub use sqlite::{SqliteFiles, SqliteTemplate};

/// Trusted provisioning hooks. Bind an immutable physical location, strategy
/// and schema revision in binding(). Verify ownership before every mutation.
/// Retry with the same identity must reconcile any previous effects.
pub trait Provisioner: Send + Sync + 'static {
    #[cfg(feature = "sqlite")]
    fn binding(&self, registry: &Arc<SqliteRegistry>) -> Result<String>;
    /// Opt in only when this backend belongs to the exact native authority.
    fn native_binding(
        &self,
        _registry: &Arc<crate::persistent_registry::native::NativeRegistry>,
    ) -> Result<String> {
        Err(invalid())
    }
    fn prepare(
        &self,
        id: &TenantId,
        defaults: &TenantMetadata,
    ) -> impl Future<Output = Result<()>> + Send;
    fn personalize(
        &self,
        id: &TenantId,
        metadata: &TenantMetadata,
    ) -> impl Future<Output = Result<()>> + Send;
    /// Call `permit.confirm_deleted()` only after physical removal succeeds.
    /// Returning success alone also allows an already absent slot to settle.
    fn destroy(&self, permit: Removal<'_>) -> impl Future<Output = Result<()>> + Send;
}

/// Issued only after a confirmed cleanup transaction reserves this allocation.
pub struct Removal<'a> {
    tenant: &'a TenantId,
    outcome: &'a mut RemovalOutcome,
}
impl Removal<'_> {
    pub fn tenant_id(&self) -> &TenantId {
        self.tenant
    }

    /// Report a physical change. Delivery still waits for cleanup and settlement.
    pub fn confirm_deleted(self) {
        self.outcome.deleted = true;
    }
}

#[derive(Default)]
struct RemovalOutcome {
    deleted: bool,
}

impl crate::database::events::Effect for RemovalOutcome {
    fn changed(&self, _: &TenantId, operation: DatabaseOperation) -> bool {
        operation == DatabaseOperation::Delete && self.deleted
    }
}

async fn destroy_database(backend: &impl Provisioner, tenant: &TenantId) -> Result<RemovalOutcome> {
    let mut outcome = RemovalOutcome::default();
    backend
        .destroy(Removal {
            tenant,
            outcome: &mut outcome,
        })
        .await?;
    Ok(outcome)
}

#[derive(Clone, Copy, Debug)]
#[cfg(feature = "sqlite")]
pub enum Fallback {
    Reject,
    Provision,
    Queue,
    Wait(Duration),
}

#[derive(Clone)]
#[cfg(feature = "sqlite")]
pub struct PoolConfig {
    pub name: String,
    pub plan: String,
    pub region: String,
    pub minimum: u32,
    pub target: u32,
    pub concurrency: u32,
    pub lifetime: Duration,
    pub fallback: Fallback,
    pub defaults: TenantMetadata,
}

#[cfg(feature = "sqlite")]
pub struct Pool<P> {
    registry: Arc<SqliteRegistry>,
    config: PoolConfig,
    backend: P,
    disk: Arc<Disk>,
}

#[cfg(feature = "sqlite")]
pub struct Registration {
    pub request_id: String,
    pub external: String,
    /// A domain already verified by the trusted application, if any.
    pub domain: Option<String>,
    pub metadata: TenantMetadata,
}

#[derive(Debug)]
#[cfg(feature = "sqlite")]
pub enum Claim {
    Active(RegistryRecord),
    Pending(TenantId),
}

#[cfg(feature = "sqlite")]
#[derive(db::FromRow)]
struct Slot {
    identity: Vec<u8>,
    stage: String,
    version: i64,
    profile: String,
    domain: Option<String>,
    request_id: Option<String>,
    fingerprint: Option<Vec<u8>>,
    created: i64,
    changed: i64,
    link: i64,
}
#[cfg(feature = "sqlite")]
impl Slot {
    fn id(&self) -> Result<TenantId> {
        Ok(TenantId::from_canonical_bytes(&self.identity)?)
    }

    async fn storage_created(&self, tx: &mut Transaction<'_>) -> Result<bool> {
        Ok(tx
            .query("SELECT 1 FROM tenancy_lifecycle WHERE identity=? AND kind='StorageCreated' LIMIT 1")
            .bind(&self.identity)
            .scalar::<i64>()
            .await?
            .is_some())
    }
}

#[cfg(feature = "sqlite")]
async fn slot(tx: &mut Transaction<'_>, pool: &str, id: &TenantId) -> Result<Slot> {
    tx.query(
        "SELECT identity,stage,version,profile,domain,request_id,fingerprint,created,changed,link
        FROM tenancy_slots WHERE identity=? AND pool=?",
    )
    .bind(id.canonical_bytes())
    .bind(pool)
    .select_one_as::<Slot>()
    .await?
    .ok_or_else(stale)
}

#[cfg(feature = "sqlite")]
async fn transition(
    tx: &mut Transaction<'_>,
    entry: &Slot,
    next: &str,
    event: EventKind,
) -> Result<()> {
    let changed = tx
        .query(
            "UPDATE tenancy_slots SET stage=?,version=version+1,changed=?
        WHERE identity=? AND version=? AND stage=?",
        )
        .bind(next)
        .bind(now()?)
        .bind(&entry.identity)
        .bind(entry.version)
        .bind(&entry.stage)
        .statement()
        .await?;
    if changed.rows_affected() != 1 {
        return Err(stale());
    }
    emit(tx, &entry.id()?, event).await
}

#[cfg(feature = "sqlite")]
fn label(s: &str) -> Result<()> {
    if s.is_empty()
        || s.len() > 128
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
impl<P: Provisioner> Pool<P> {
    /// Opt in by installing the lifecycle tables and opening a named pool.
    /// Plan, region, defaults, disk and database configuration are pinned.
    pub async fn open(
        registry: Arc<SqliteRegistry>,
        config: PoolConfig,
        backend: P,
        disk: Arc<Disk>,
    ) -> Result<Self> {
        registry.verifier().require_central()?;
        for s in [&config.name, &config.plan, &config.region] {
            label(s)?;
        }
        if config.minimum > config.target
            || config.target > 10000
            || !(1..=64).contains(&config.concurrency)
            || config.lifetime.as_secs() == 0
            || config.lifetime > Duration::from_secs(365 * 86400)
            || matches!(config.fallback,Fallback::Wait(d) if d.is_zero()||d>Duration::from_secs(300))
        {
            return Err(invalid());
        }
        let adapter = backend.binding(&registry)?;
        if adapter.is_empty() {
            return Err(invalid());
        }
        let binding = serde_json::to_string(&(
            &config.plan,
            &config.region,
            config.defaults.encode()?,
            config.minimum,
            config.target,
            config.concurrency,
            config.lifetime.as_millis(),
            format!("{:?}", config.fallback),
            adapter,
            disk.placement(&registry)?,
        ))?;
        registry.transact(async |tx|{
            tx.query("INSERT INTO tenancy_pools(name,binding) VALUES(?,?) ON CONFLICT(name) DO NOTHING")
                .bind(&config.name).bind(&binding).statement().await?;
            let current=tx.query("SELECT binding FROM tenancy_pools WHERE name=?")
                .bind(&config.name).scalar::<String>().await?;
            if current.as_deref()!=Some(&binding){return Err(invalid())}
            Ok(())
        }).await?;
        Ok(Self {
            registry,
            config,
            backend,
            disk,
        })
    }

    /// Return the verified active allocation for a customer-facing key.
    pub async fn resolve(&self, external: &str) -> Result<Option<RegistryRecord>> {
        label(external)?;
        self.registry.transact(async |tx|{
            let raw=tx.query("SELECT identity FROM tenancy_slots WHERE pool=? AND external=? AND stage='active'")
                .bind(&self.config.name).bind(external).scalar::<Vec<u8>>().await?;
            let Some(raw)=raw else{return Ok(None)};
            Ok(self.registry.read_record(tx,&TenantId::from_canonical_bytes(&raw)?).await?.filter(RegistryRecord::is_active))
        }).await
    }

    pub async fn rename(&self, expected: &RegistryRevision, external: &str) -> Result<()> {
        label(external)?;
        self.registry.verify_store_revision(expected)?;
        self.registry.transact(async |tx|{
            let result=tx.query("UPDATE tenancy_slots SET external=?,version=version+1
                WHERE pool=? AND identity=? AND stage='active' AND EXISTS
                (SELECT 1 FROM tenancy_registry WHERE identity=tenancy_slots.identity AND revision=? AND active=1)")
                .bind(external).bind(&self.config.name).bind(expected.tenant_id().canonical_bytes())
                .bind(expected.number()).statement().await?;
            if result.rows_affected()!=1{return Err(stale())}
            Ok(())
        }).await
    }

    /// Register a native Laravel callback. Each tick obtains a fresh grant.
    pub fn schedule(self: &Arc<Self>, schedule: &mut Schedule, issuer: Authority) -> Result<()> {
        if !issuer.verifier().same(self.registry.verifier()) {
            return Err(invalid());
        }
        let pool = self.clone();
        schedule
            .call(move || {
                let pool = pool.clone();
                let issuer = issuer.clone();
                async move {
                    run_central(issuer.grant_central()?, async {
                        pool.drain_queue().await?;
                        pool.replenish().await?;
                        Ok::<_, laravel::Error>(())
                    })
                    .await?
                }
            })
            .name(format!("tenancy-refill-{}", self.config.name))
            .every_minute();
        Ok(())
    }

    /// Prepare one item regardless of the low-water mark, bounded by target.
    pub async fn prepare(&self) -> Result<Option<TenantId>> {
        let _guard = self.registry.lock_provisioning()?;
        let row = self
            .registry
            .transact(async |tx| {
                if !self.capacity(tx).await? || self.available(tx).await? >= self.config.target {
                    return Ok(None);
                }
                Ok(Some(self.reserve(tx, None, false).await?))
            })
            .await?;
        let Some(row) = row else { return Ok(None) };
        let id = row.id()?;
        self.finish(row).await?;
        Ok(Some(id))
    }

    pub async fn replenish(&self) -> Result<u32> {
        let level = self
            .registry
            .transact(async |tx| self.available(tx).await)
            .await?;
        if level >= self.config.minimum {
            return Ok(0);
        }
        let mut filled = 0;
        for _ in level..self.config.target {
            if self.prepare().await?.is_none() {
                break;
            }
            filled += 1;
        }
        Ok(filled)
    }

    async fn finish(&self, row: Slot) -> Result<Option<RegistryRecord>> {
        let id = row.id()?;
        let result = self.perform(&row, &id).await;
        if result.is_err() {
            // If activation actually committed, the version predicate prevents
            // any rollback to a pending state or a contradictory failure event.
            let failed = if row.request_id.is_some() {
                "retry"
            } else {
                "failed"
            };
            self.registry
                .transact(async |tx| transition(tx, &row, failed, EventKind::Failed).await)
                .await?;
        }
        result
    }

    async fn perform(&self, row: &Slot, id: &TenantId) -> Result<Option<RegistryRecord>> {
        let assigned = row.request_id.is_some();
        let create = DatabaseChange::allocation(id, row.version, DatabaseOperation::Create);
        let version = row
            .version
            .checked_add(1)
            .ok_or(RegistryError::RevisionExhausted)?;
        // Both a rejected claim and an interrupted pending migration can
        // return an existing allocation to preparing. Only claims are assigned.
        let prepared = row.stage == "preparing"
            && row.version > 1
            && self
                .registry
                .transact(async |tx| row.storage_created(tx).await)
                .await?;
        let creating = row.stage == "preparing" && !prepared;
        let pulling = assigned && (row.stage == "claiming" || prepared);
        if row.stage == "preparing" {
            if !assigned && creating {
                lifecycle::proposal(crate::events::CreatingPendingTenant {
                    tenant: id.clone(),
                    version: row.version,
                })
                .await?;
            }
            if pulling {
                lifecycle::proposal(crate::events::PullingPendingTenant {
                    tenant: id.clone(),
                    version: row.version,
                })
                .await?;
            } else if creating {
                create.before().await?;
            }
        }
        let metadata = TenantMetadata::parse(&row.profile)?;
        let names = row.domain.iter().cloned().collect::<Vec<_>>();
        let mut events = Vec::new();
        if assigned {
            events.push(Mutation::Tenant {
                tenant: id.clone(),
                revision: 1,
                kind: TenantMutation::Created,
            });
            events.extend(lifecycle::diff(&[(id, &[], &names)]));
            lifecycle::dispatch_before(&events).await?;
        }
        self.registry.verifier().require_central()?;
        if row.stage == "preparing" {
            self.backend.prepare(id, &self.config.defaults).await?;
            self.disk.prepare_slot(id)?;
        }
        if assigned {
            self.disk.check_slot(id)?;
            self.backend.personalize(id, &metadata).await?;
        }
        let published = self.registry.transact(async |tx|{
            if creating {
                emit(tx,id,EventKind::StorageCreated).await?;
            }
            if !assigned{
                transition(tx,row,"ready",EventKind::Ready).await?;
                return Ok(None)
            }
            self.registry.notify(tx, events.clone()).await?;
            transition(tx,row,"active",EventKind::Activated).await?;
            tx.query("INSERT INTO tenancy_registry(identity,revision,active,metadata) VALUES(?,1,1,?)")
                .bind(&row.identity).bind(metadata.encode()?).statement().await?;
            domains::write(tx,id,&names).await?;
            lifecycle::after_commit(tx, events).await?;
            Ok(Some(self.registry.read_record(tx,id).await?.ok_or_else(stale)?))
        }).await?;
        if creating {
            create.confirmed(&()).await;
        }
        let tenant = id.clone();
        if !assigned && creating {
            lifecycle::dispatch_committed(crate::events::PendingTenantCreated { tenant, version })
                .await;
        } else if pulling {
            lifecycle::dispatch_committed(crate::events::PendingTenantPulled { tenant, version })
                .await;
        }
        Ok(published)
    }
}
