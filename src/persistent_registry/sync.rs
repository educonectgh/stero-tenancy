//! Central, versioned resource projections for public application data.
//! Only the application policy may attest source identity. Workers receive
//! a sequence number, never the record, connection details or credentials.
use super::RegistryRevision;
#[cfg(feature = "sqlite")]
use super::SqliteRegistry;
use super::lifecycle::dispatch_committed;
use crate::durable::RegistryHandle;
use crate::events::{
    CentralResourceAttachedToTenant, CentralResourceDetachedFromTenant, SyncMasterDeleted,
    SyncMasterRestored, SyncedResourceDeleted, SyncedResourceSaved,
    SyncedResourceSavedInForeignDatabase,
};
use crate::{ScopeError, TenantId};
use laravel::{
    Result,
    db::{Driver, Transaction},
};
use std::collections::BTreeMap;

use crate::queue::IdQueue;
use std::time::Duration;

mod queued;
pub use queued::{SyncClaim, listen};

impl GlobalId {
    pub fn kind(self) -> &'static str {
        self.kind
    }
    pub fn value(self) -> u128 {
        self.key
    }

    /// Use only stable type definitions and non-secret ID components.
    pub async fn enqueue(
        self,
        queue: &IdQueue,
        target: &RegistryRevision,
        version: i64,
    ) -> Result<()> {
        queue.sync_registry().verify_current(target).await?;
        if version <= 0 {
            return Err(ScopeError::Conflict.into());
        }
        let ids = [
            target.tenant_id().clone(),
            self.key.to_string().parse()?,
            version.to_string().parse()?,
            target.number().to_string().parse()?,
        ];
        queue
            .dispatch_central(
                &format!("sync.{}.v1", self.kind),
                &ids,
                Duration::from_secs(300),
            )
            .await?;
        Ok(())
    }
}

pub type Fields = BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalId {
    kind: &'static str,
    key: u128,
}
impl GlobalId {
    pub fn new(kind: &'static str, key: u128) -> Result<Self> {
        if !valid(kind) || key == 0 {
            return Err(ScopeError::Conflict.into());
        }
        Ok(Self { kind, key })
    }
}

fn valid(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

pub struct Schema {
    pub create: &'static [&'static str],
    pub update: &'static [&'static str],
}
impl Schema {
    fn check(&self, fields: &Fields, creation: bool) -> Result<()> {
        let list = if creation { self.create } else { self.update };
        if fields.is_empty()
            || fields.len() > 32
            || fields.iter().any(|(key, v)| {
                !valid(key)
                    || !list.contains(&key.as_str())
                    || v.len() > 1024
                    || matches!(
                        key.as_str(),
                        "id" | "tenant"
                            | "tenant_id"
                            | "global_id"
                            | "revision"
                            | "password"
                            | "secret"
                            | "token"
                            | "credentials"
                    )
            })
        {
            return Err(ScopeError::Conflict.into());
        }
        Ok(())
    }
}

pub enum Change<'a> {
    Create(Fields),
    Update(Fields),
    Attach(&'a RegistryRevision, i64),
    Detach(&'a RegistryRevision),
    Delete,
    Restore,
    ForceDelete,
}

pub struct Mutation<'a> {
    pub key: GlobalId,
    pub expected: i64,
    pub source: Option<&'a RegistryRevision>,
    pub change: Change<'a>,
}

#[derive(laravel::db::FromRow)]
struct Master {
    version: i64,
    state: String,
    fields: String,
}

#[derive(laravel::db::FromRow)]
struct Link {
    identity: Vec<u8>,
    revision: i64,
    local_id: i64,
    attached: i64,
    applied: i64,
    detach_version: Option<i64>,
}

pub struct Delivery {
    pub(crate) owner: RegistryRevision,
    pub(crate) key: GlobalId,
    pub version: i64,
    pub local_id: i64,
    pub fields: Fields,
    pub state: String,
    pub source: Option<TenantId>,
    pub action: String,
}

impl Delivery {
    fn deletion_force(&self) -> Option<bool> {
        match self.state.as_str() {
            "deleted" => Some(false),
            "purged" | "detached" => Some(true),
            _ => None,
        }
    }
}

async fn links(tx: &mut Transaction<'_>, key: GlobalId) -> Result<Vec<Link>> {
    tx.query(match tx.driver(){
                Driver::Postgres=>"SELECT identity, revision, local_id, attached, applied, detach_version FROM tenancy_sync_links WHERE kind=$1 AND global_id=$2 ORDER BY identity",
                _=>"SELECT identity, revision, local_id, attached, applied, detach_version FROM tenancy_sync_links WHERE kind=? AND global_id=? ORDER BY identity",
            })
        .bind(key.kind).bind(key.key.to_be_bytes().to_vec()).select_as::<Link>().await
}

#[cfg(feature = "sqlite")]
async fn add_column(
    tx: &mut Transaction<'_>,
    exists: &'static str,
    alter: &'static str,
) -> Result<()> {
    if tx.query(exists).scalar::<i64>().await?.is_none() {
        tx.query(alter).statement().await?;
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
impl SqliteRegistry {
    pub async fn install_sync(&self) -> Result<()> {
        self.transact(async |tx|{
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_sync_failures(seq INTEGER PRIMARY KEY,kind TEXT NOT NULL,global_id BLOB NOT NULL,identity BLOB NOT NULL,version INTEGER NOT NULL)").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_sync_master(kind TEXT,global_id BLOB,version INTEGER NOT NULL,state TEXT NOT NULL,fields TEXT NOT NULL,PRIMARY KEY(kind,global_id))").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_sync_links(kind TEXT,global_id BLOB,identity BLOB,revision INTEGER NOT NULL,local_id INTEGER NOT NULL,attached INTEGER NOT NULL,applied INTEGER NOT NULL,PRIMARY KEY(kind,global_id,identity),UNIQUE(kind,identity,local_id))").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_sync_events(seq INTEGER PRIMARY KEY,kind TEXT,global_id BLOB,version INTEGER NOT NULL,source BLOB,action TEXT NOT NULL,UNIQUE(kind,global_id,version))").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_sync_claims(kind TEXT NOT NULL,global_id BLOB NOT NULL,identity BLOB NOT NULL,revision INTEGER NOT NULL,version INTEGER NOT NULL,PRIMARY KEY(kind,global_id,identity))").statement().await?;
            add_column(tx, "SELECT 1 FROM pragma_table_info('tenancy_sync_links') WHERE name='detach_version'", "ALTER TABLE tenancy_sync_links ADD COLUMN detach_version INTEGER").await?;
            add_column(tx, "SELECT 1 FROM pragma_table_info('tenancy_sync_failures') WHERE name='phase'", "ALTER TABLE tenancy_sync_failures ADD COLUMN phase TEXT NOT NULL DEFAULT 'apply'").await?;
            add_column(tx, "SELECT 1 FROM pragma_table_info('tenancy_sync_failures') WHERE name='evidence'", "ALTER TABLE tenancy_sync_failures ADD COLUMN evidence INTEGER").await?;
            Ok(())
        }).await
    }
}

macro_rules! sync_operations {
    ($registry:ty, $variant:ident) => {
        impl $registry {
            pub async fn propagate(
                &self,
                schema: &Schema,
                mutation: Mutation<'_>,
                permit: impl FnOnce(&Mutation<'_>) -> bool,
            ) -> Result<i64> {
                Projections::$variant(self)
                    .propagate(schema, mutation, permit)
                    .await
            }
            pub async fn rebind_sync(
                &self,
                key: GlobalId,
                target: &RegistryRevision,
                permit: impl FnOnce(&RegistryRevision, i64) -> bool,
            ) -> Result<()> {
                Projections::$variant(self)
                    .rebind_sync(key, target, permit)
                    .await
            }
            pub async fn pending_sync(
                &self,
                key: GlobalId,
                target: &RegistryRevision,
                version: i64,
            ) -> Result<Option<Delivery>> {
                Projections::$variant(self)
                    .pending_sync(key, target, version)
                    .await
            }
            pub async fn reconcile_sync(
                &self,
                key: GlobalId,
                target: &RegistryRevision,
                permit: impl FnOnce(GlobalId, &RegistryRevision) -> bool,
            ) -> Result<Option<Delivery>> {
                Projections::$variant(self)
                    .reconcile_sync(key, target, permit)
                    .await
            }
            pub async fn acknowledge_sync(
                &self,
                key: GlobalId,
                target: &RegistryRevision,
                version: i64,
            ) -> Result<()> {
                Projections::$variant(self)
                    .acknowledge_sync(key, target, version)
                    .await
            }
            /// Inspect an unresolved delivery using the current registry observation.
            pub async fn sync_claim(
                &self,
                key: GlobalId,
                target: &RegistryRevision,
            ) -> Result<Option<SyncClaim>> {
                Projections::$variant(self).sync_claim(key, target).await
            }
            /// Release only the exact recorded claim after workers are stopped,
            /// outstanding leases are reconciled and the destination is reviewed.
            /// This journals the evidence without acknowledging or replaying delivery.
            pub async fn review_sync_claim(
                &self,
                key: GlobalId,
                target: &RegistryRevision,
                claim: &SyncClaim,
                evidence: std::num::NonZeroU32,
            ) -> Result<()> {
                Projections::$variant(self)
                    .review_sync_claim(key, target, claim, evidence)
                    .await
            }
        }
    };
}
#[cfg(feature = "sqlite")]
sync_operations!(SqliteRegistry, Legacy);
sync_operations!(super::native::NativeRegistry, Native);
pub(crate) enum Projections<'a> {
    #[cfg(feature = "sqlite")]
    Legacy(&'a SqliteRegistry),
    Native(&'a super::native::NativeRegistry),
}
impl RegistryHandle {
    pub(crate) fn projections(&self) -> Projections<'_> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(s) => Projections::Legacy(s),
            Self::Native(s) => Projections::Native(s),
        }
    }
}
impl Projections<'_> {
    fn require_central(&self) -> Result<()> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(s) => s.verifier(),
            Self::Native(s) => s.admission_verifier()?,
        }
        .require_central()?;
        Ok(())
    }
    async fn transact<T>(
        &self,
        work: impl AsyncFnOnce(&mut Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        self.require_central()?;
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(s) => s.transact(work).await,
            Self::Native(s) => s.transact(true, work).await,
        }
    }
    async fn sync_owner(&self, tx: &mut Transaction<'_>, rev: &RegistryRevision) -> Result<()> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => {
                store.verify_store_revision(rev)?;
                let row = store
                    .read_record(tx, rev.tenant_id())
                    .await?
                    .ok_or(ScopeError::Conflict)?;
                if !row.is_active() || row.revision() != rev {
                    return Err(ScopeError::Conflict.into());
                }
            }
            Self::Native(store) => {
                store.active_for_lease(tx, rev).await?;
            }
        }
        Ok(())
    }

    /// Compare-and-swap rejects reordered and repeated commands. A source
    /// tenant can only mutate an existing mapping or propose its own attach.
    pub async fn propagate(
        &self,
        schema: &Schema,
        mutation: Mutation<'_>,
        permit: impl FnOnce(&Mutation<'_>) -> bool,
    ) -> Result<i64> {
        let target = match &mutation.change {
            Change::Attach(target, _) | Change::Detach(target) => Some(*target),
            _ => None,
        };
        let source = mutation.source;
        let key = mutation.key;
        let event = self.transact(async |tx|{
            if !permit(&mutation){return Err(ScopeError::Conflict.into())}
            let Mutation{key,expected,source,change}=mutation;
            let bytes=key.key.to_be_bytes().to_vec();
            let before=tx.query(match tx.driver(){
                Driver::Postgres=>"SELECT version,state,fields FROM tenancy_sync_master WHERE kind=$1 AND global_id=$2",
                _=>"SELECT version,state,fields FROM tenancy_sync_master WHERE kind=? AND global_id=?",
            }).bind(key.kind).bind(bytes.clone()).select_one_as::<Master>().await?;
            if before.as_ref().map_or(0,|m|m.version)!=expected || expected==i64::MAX{return Err(ScopeError::Conflict.into())}
            let version=expected+1;
            let previous=links(tx,key).await?;
            if let Some(rev)=source{
                self.sync_owner(tx,rev).await?;
                ensure_unclaimed(tx,key,rev).await?;
                if !matches!(&change,Change::Attach(target,_) if *target==rev) &&
                    !previous.iter().any(|l|l.identity==rev.tenant_id().canonical_bytes() && l.revision==rev.number() && l.attached==1 && l.applied==expected){
                    return Err(ScopeError::Conflict.into())
                }
                if matches!(&change,Change::Detach(target)|Change::Attach(target,_) if *target!=rev){return Err(ScopeError::Conflict.into())}
            }
            let mut fields:Fields=if let Some(m)=&before{serde_json::from_str(&m.fields)?}else{Fields::new()};
            let mut state=before.as_ref().map_or("new",|m|m.state.as_str());
            let action=match change{
                Change::Create(data) if state=="new" && source.is_none()=>{schema.check(&data,true)?;fields=data;state="active";"create"}
                Change::Update(data) if state=="active"=>{schema.check(&data,false)?;fields.extend(data);"update"}
                Change::Attach(target,local) if state=="active" && local>0=>{
                    self.sync_owner(tx,target).await?;
                    let id=target.tenant_id().canonical_bytes();
                    if previous.iter().any(|l|l.identity==id && (l.attached!=0 || l.local_id!=local)){return Err(ScopeError::Conflict.into())}
                    // Update only the exact detached link. An upsert on MySQL could
                    // otherwise match a different global resource's local ID.
                    if let Some(link)=previous.iter().find(|l|l.identity==id){
                        let count=tx.query(match tx.driver(){
                Driver::Postgres=>"UPDATE tenancy_sync_links SET revision=$1,attached=1 WHERE kind=$2 AND global_id=$3 AND identity=$4 AND revision=$5 AND attached=0",
                _=>"UPDATE tenancy_sync_links SET revision=?,attached=1 WHERE kind=? AND global_id=? AND identity=? AND revision=? AND attached=0",
            })
                            .bind(target.number()).bind(key.kind).bind(bytes.clone()).bind(id).bind(link.revision).update().await?;
                        if count!=1{return Err(ScopeError::Conflict.into())}
                    }else{
                        tx.query(match tx.driver(){
                Driver::Postgres=>"INSERT INTO tenancy_sync_links(kind,global_id,identity,revision,local_id,attached,applied) VALUES($1,$2,$3,$4,$5,1,0)",
                _=>"INSERT INTO tenancy_sync_links(kind,global_id,identity,revision,local_id,attached,applied) VALUES(?,?,?,?,?,1,0)",
            })
                            .bind(key.kind).bind(bytes.clone()).bind(id).bind(target.number()).bind(local).statement().await?;
                    }
                    "attach"
                }
                Change::Detach(target) if state=="active"=>{
                    self.sync_owner(tx,target).await?;
                    let count=tx.query(match tx.driver(){
                Driver::Postgres=>"UPDATE tenancy_sync_links SET attached=-1,detach_version=$1 WHERE kind=$2 AND global_id=$3 AND identity=$4 AND revision=$5 AND attached=1",
                _=>"UPDATE tenancy_sync_links SET attached=-1,detach_version=? WHERE kind=? AND global_id=? AND identity=? AND revision=? AND attached=1",
            })
                        .bind(version).bind(key.kind).bind(bytes.clone()).bind(target.tenant_id().canonical_bytes()).bind(target.number()).update().await?;
                    if count!=1{return Err(ScopeError::Conflict.into())}
                    "detach"
                }
                Change::Delete if state=="active"=>{state="deleted";"delete"}
                Change::Restore if state=="deleted"=>{state="active";"restore"}
                Change::ForceDelete if state=="deleted" && source.is_none()=>{state="purged";fields.clear();"purge"}
                _=>return Err(ScopeError::Conflict.into())
            };
            tx.query(match tx.driver(){
                Driver::Postgres=>"INSERT INTO tenancy_sync_master(kind,global_id,version,state,fields) VALUES($1,$2,$3,$4,$5) ON CONFLICT(kind,global_id) DO UPDATE SET version=excluded.version,state=excluded.state,fields=excluded.fields",
                Driver::MySql|Driver::MariaDb=>"INSERT INTO tenancy_sync_master(kind,global_id,version,state,fields) VALUES(?,?,?,?,?) ON DUPLICATE KEY UPDATE version=VALUES(version),state=VALUES(state),fields=VALUES(fields)",
                _=>"INSERT INTO tenancy_sync_master(kind,global_id,version,state,fields) VALUES(?,?,?,?,?) ON CONFLICT(kind,global_id) DO UPDATE SET version=excluded.version,state=excluded.state,fields=excluded.fields",
            })
                .bind(key.kind).bind(bytes.clone()).bind(version).bind(state).bind(serde_json::to_string(&fields)?).statement().await?;
            let origin=source.map(|r|r.tenant_id().canonical_bytes()).unwrap_or_default();
            tx.query(match tx.driver(){
                Driver::Postgres=>"INSERT INTO tenancy_sync_events(kind,global_id,version,source,action) VALUES($1,$2,$3,$4,$5)",
                _=>"INSERT INTO tenancy_sync_events(kind,global_id,version,source,action) VALUES(?,?,?,?,?)",
            })
                .bind(key.kind).bind(bytes.clone()).bind(version).bind(origin.clone()).bind(action).statement().await?;
            if source.is_some() && action!="attach"{
                tx.query(match tx.driver(){
                Driver::Postgres=>"UPDATE tenancy_sync_links SET applied=$1,attached=GREATEST(0,attached),detach_version=NULL WHERE kind=$2 AND global_id=$3 AND identity=$4",
                Driver::MySql|Driver::MariaDb=>"UPDATE tenancy_sync_links SET applied=?,attached=GREATEST(0,attached),detach_version=NULL WHERE kind=? AND global_id=? AND identity=?",
                _=>"UPDATE tenancy_sync_links SET applied=?,attached=MAX(0,attached),detach_version=NULL WHERE kind=? AND global_id=? AND identity=?",
            })
                    .bind(version).bind(key.kind).bind(bytes).bind(origin).update().await?;
            }
            Ok(SyncedResourceSaved {
                kind: key.kind, global_id: key.key, version, action,
                source: source.map(|rev| rev.tenant_id().clone()),
            })
        }).await?;
        let version = event.version;
        let action = event.action;
        dispatch_committed(event).await;
        let GlobalId {
            kind,
            key: global_id,
        } = key;
        match (action, target) {
            ("attach", Some(target)) => {
                dispatch_committed(CentralResourceAttachedToTenant {
                    kind,
                    global_id,
                    version,
                    tenant: target.tenant_id().clone(),
                    revision: target.number(),
                })
                .await;
            }
            ("detach", Some(target)) => {
                dispatch_committed(CentralResourceDetachedFromTenant {
                    kind,
                    global_id,
                    version,
                    tenant: target.tenant_id().clone(),
                    revision: target.number(),
                })
                .await;
            }
            ("delete" | "purge", _) => {
                let force = action == "purge";
                dispatch_committed(SyncMasterDeleted {
                    kind,
                    global_id,
                    version,
                    force,
                })
                .await;
                notify_deleted(key, source, version, force).await;
            }
            ("restore", _) => {
                dispatch_committed(SyncMasterRestored {
                    kind,
                    global_id,
                    version,
                })
                .await;
            }
            _ => {}
        }
        Ok(version)
    }

    /// Reauthorize a stable local mapping after a tenant revision change.
    /// An unresolved delivery must be reconciled before changing its binding.
    pub async fn rebind_sync(
        &self,
        key: GlobalId,
        target: &RegistryRevision,
        permit: impl FnOnce(&RegistryRevision, i64) -> bool,
    ) -> Result<()> {
        self.transact(async |tx| {
            self.sync_owner(tx, target).await?;
            ensure_unclaimed(tx, key, target).await?;
            let link = find_link(tx, key, target).await?;
            if link.attached == 0 || link.revision >= target.number() || !permit(target, link.local_id) {
                return Err(ScopeError::Conflict.into());
            }
            let count = tx.query(match tx.driver(){
                Driver::Postgres=>"UPDATE tenancy_sync_links SET revision=$1 WHERE kind=$2 AND global_id=$3 AND identity=$4 AND revision=$5",
                _=>"UPDATE tenancy_sync_links SET revision=? WHERE kind=? AND global_id=? AND identity=? AND revision=?",
            })
                .bind(target.number()).bind(key.kind).bind(key.key.to_be_bytes().to_vec())
                .bind(link.identity).bind(link.revision).update().await?;
            if count != 1 {
                return Err(ScopeError::Conflict.into());
            }
            Ok(())
        }).await
    }

    /// Inspect a pending projection. Applications performing manual delivery
    /// must serialize it with their destination writes. Queued delivery uses
    /// the package's durable claim instead.
    pub async fn pending_sync(
        &self,
        key: GlobalId,
        target: &RegistryRevision,
        version: i64,
    ) -> Result<Option<Delivery>> {
        self.transact(async |tx| {
            ensure_unclaimed(tx, key, target).await?;
            self.pending_sync_in(tx, key, target, Some(version)).await
        })
        .await
    }

    /// Discover the latest pending delivery, including any unacknowledged
    /// detach, under fresh authorization.
    pub async fn reconcile_sync(
        &self,
        key: GlobalId,
        target: &RegistryRevision,
        permit: impl FnOnce(GlobalId, &RegistryRevision) -> bool,
    ) -> Result<Option<Delivery>> {
        self.require_central()?;
        if !permit(key, target) {
            return Err(ScopeError::Conflict.into());
        }
        self.transact(async |tx| {
            ensure_unclaimed(tx, key, target).await?;
            self.pending_sync_in(tx, key, target, None).await
        })
        .await
    }

    async fn pending_sync_in(
        &self,
        tx: &mut Transaction<'_>,
        key: GlobalId,
        target: &RegistryRevision,
        requested: Option<i64>,
    ) -> Result<Option<Delivery>> {
        self.sync_owner(tx, target).await?;
        let link = find_link(tx, key, target).await?;
        if link.revision != target.number() {
            return Err(ScopeError::Conflict.into());
        }
        let bytes = key.key.to_be_bytes().to_vec();
        let master = tx
            .query(match tx.driver(){
                Driver::Postgres=>"SELECT version,state,fields FROM tenancy_sync_master WHERE kind=$1 AND global_id=$2",
                _=>"SELECT version,state,fields FROM tenancy_sync_master WHERE kind=? AND global_id=?",
            })
            .bind(key.kind)
            .bind(bytes.clone())
            .select_one_as::<Master>()
            .await?
            .ok_or(ScopeError::Conflict)?;
        let version = if link.attached == -1 {
            link.detach_version.ok_or(ScopeError::Conflict)?
        } else {
            master.version
        };
        if requested.is_some_and(|requested| requested != version && requested != master.version) {
            return Err(ScopeError::Conflict.into());
        }
        if link.applied >= version || link.attached == 0 {
            return Ok(None);
        }
        #[derive(laravel::db::FromRow)]
        struct Event {
            source: Vec<u8>,
            action: String,
        }
        let event = tx.query(match tx.driver(){
                Driver::Postgres=>"SELECT source,action FROM tenancy_sync_events WHERE kind=$1 AND global_id=$2 AND version=$3",
                _=>"SELECT source,action FROM tenancy_sync_events WHERE kind=? AND global_id=? AND version=?",
            })
            .bind(key.kind).bind(bytes).bind(version).select_one_as::<Event>().await?.ok_or(ScopeError::Conflict)?;
        let (state, fields) = if link.attached == -1 {
            ("detached".into(), Fields::new())
        } else {
            (master.state, serde_json::from_str(&master.fields)?)
        };
        Ok(Some(Delivery {
            owner: target.clone(),
            key,
            version,
            local_id: link.local_id,
            fields,
            state,
            source: if event.source.is_empty() {
                None
            } else {
                Some(TenantId::from_canonical_bytes(&event.source)?)
            },
            action: event.action,
        }))
    }

    pub async fn acknowledge_sync(
        &self,
        key: GlobalId,
        target: &RegistryRevision,
        version: i64,
    ) -> Result<()> {
        let deletion_force = self
            .transact(async |tx| {
                ensure_unclaimed(tx, key, target).await?;
                let delivery = self
                    .pending_sync_in(tx, key, target, Some(version))
                    .await?
                    .filter(|event| event.version == version)
                    .ok_or(ScopeError::Conflict)?;
                acknowledge_link(tx, key, target, version).await?;
                Ok(delivery.deletion_force())
            })
            .await?;
        notify_applied(key, target, version, deletion_force).await;
        Ok(())
    }
}

async fn notify_applied(
    key: GlobalId,
    target: &RegistryRevision,
    version: i64,
    deletion_force: Option<bool>,
) {
    dispatch_committed(SyncedResourceSavedInForeignDatabase {
        kind: key.kind,
        global_id: key.key,
        version,
        tenant: target.tenant_id().clone(),
        revision: target.number(),
    })
    .await;
    if let Some(force) = deletion_force {
        notify_deleted(key, Some(target), version, force).await;
    }
}

async fn notify_deleted(
    key: GlobalId,
    tenant: Option<&RegistryRevision>,
    version: i64,
    force: bool,
) {
    dispatch_committed(SyncedResourceDeleted {
        kind: key.kind,
        global_id: key.key,
        version,
        tenant: tenant.map(|revision| revision.tenant_id().clone()),
        revision: tenant.map(RegistryRevision::number),
        force,
    })
    .await;
}

async fn find_link(
    tx: &mut Transaction<'_>,
    key: GlobalId,
    target: &RegistryRevision,
) -> Result<Link> {
    tx.query(match tx.driver(){
                Driver::Postgres=>"SELECT identity,revision,local_id,attached,applied,detach_version FROM tenancy_sync_links
        WHERE kind=$1 AND global_id=$2 AND identity=$3",
                _=>"SELECT identity,revision,local_id,attached,applied,detach_version FROM tenancy_sync_links
        WHERE kind=? AND global_id=? AND identity=?",
            })
    .bind(key.kind)
    .bind(key.key.to_be_bytes().to_vec())
    .bind(target.tenant_id().canonical_bytes())
    .select_one_as::<Link>()
    .await?
    .ok_or_else(|| ScopeError::Conflict.into())
}

async fn ensure_unclaimed(
    tx: &mut Transaction<'_>,
    key: GlobalId,
    target: &RegistryRevision,
) -> Result<()> {
    if tx
        .query(match tx.driver(){
                Driver::Postgres=>"SELECT 1::BIGINT FROM tenancy_sync_claims WHERE kind=$1 AND global_id=$2 AND identity=$3",
                _=>"SELECT 1 FROM tenancy_sync_claims WHERE kind=? AND global_id=? AND identity=?",
            })
        .bind(key.kind)
        .bind(key.key.to_be_bytes().to_vec())
        .bind(target.tenant_id().canonical_bytes())
        .scalar::<i64>()
        .await?
        .is_some()
    {
        return Err(crate::queue::TerminalHandlerError.into());
    }
    Ok(())
}

async fn acknowledge_link(
    tx: &mut Transaction<'_>,
    key: GlobalId,
    target: &RegistryRevision,
    version: i64,
) -> Result<()> {
    let count = tx
        .query(match tx.driver(){
                Driver::Postgres=>"UPDATE tenancy_sync_links SET applied=$1,
        attached=CASE WHEN detach_version=$2 THEN 0 ELSE attached END,
        detach_version=CASE WHEN detach_version=$3 THEN NULL ELSE detach_version END
        WHERE kind=$4 AND global_id=$5 AND identity=$6 AND revision=$7 AND applied<$8 AND attached!=0",
                _=>"UPDATE tenancy_sync_links SET applied=?,
        attached=CASE WHEN detach_version=? THEN 0 ELSE attached END,
        detach_version=CASE WHEN detach_version=? THEN NULL ELSE detach_version END
        WHERE kind=? AND global_id=? AND identity=? AND revision=? AND applied<? AND attached!=0",
            })
        .bind(version)
        .bind(version)
        .bind(version)
        .bind(key.kind)
        .bind(key.key.to_be_bytes().to_vec())
        .bind(target.tenant_id().canonical_bytes())
        .bind(target.number())
        .bind(version)
        .update()
        .await?;
    if count != 1 {
        return Err(ScopeError::Conflict.into());
    }
    Ok(())
}
