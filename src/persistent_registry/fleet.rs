//! Opt-in, centrally administered tenant lifecycle. Pending allocations are
//! separate from the runtime registry. Only activation publishes an identity.
#[cfg(feature = "sqlite")]
use super::now_ms as now;
#[cfg(feature = "sqlite")]
use super::{
    BuiltinIdGenerator, Mutation, SqliteRegistry, TenantIdGenerator, TenantMutation, Transaction,
    db, domains, lifecycle,
};
use super::{RegistryError, RegistryRecord, RegistryRevision, TenantId, TenantMetadata};
use laravel::Result;
use sha2::{Digest, Sha256};
#[cfg(feature = "sqlite")]
use std::time::Duration;
use std::{future::Future, sync::Arc};

pub(super) async fn maintenance_changed(
    expected: &RegistryRevision,
    row: &RegistryRecord,
    on: bool,
) {
    use super::lifecycle::dispatch_committed;
    use crate::events::{TenantMaintenanceModeDisabled, TenantMaintenanceModeEnabled};
    if row.revision() == expected {
        return;
    }
    let tenant = row.tenant_id().clone();
    let revision = row.revision().number();
    if on {
        dispatch_committed(TenantMaintenanceModeEnabled { tenant, revision }).await;
    } else {
        dispatch_committed(TenantMaintenanceModeDisabled { tenant, revision }).await;
    }
}

#[cfg(feature = "sqlite")]
mod maintenance;
#[cfg(feature = "sqlite")]
pub(super) use maintenance::admit;
#[cfg(unix)]
mod pool;
#[cfg(unix)]
pub use pool::*;

fn invalid() -> laravel::Error {
    RegistryError::InvalidStore.into()
}
fn stale() -> laravel::Error {
    RegistryError::StaleRevision.into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Preparing,
    Ready,
    Claiming,
    Activated,
    Failed,
    Queued,
    Retired,
    Purging,
    Purged,
    MaintenanceOn,
    MaintenanceOff,
    StorageCreated,
    Linked,
    Unlinked,
    StorageDeleted,
    Recovered,
}
#[cfg(feature = "sqlite")]
impl EventKind {
    fn decode(value: &str) -> Result<Self> {
        use EventKind::*;
        [
            Preparing,
            Ready,
            Claiming,
            Activated,
            Failed,
            Queued,
            Retired,
            Purging,
            Purged,
            MaintenanceOn,
            MaintenanceOff,
            StorageCreated,
            Linked,
            Unlinked,
            StorageDeleted,
            Recovered,
        ]
        .into_iter()
        .find(|kind| format!("{kind:?}") == value)
        .ok_or_else(invalid)
    }
}
#[cfg(feature = "sqlite")]
#[derive(db::FromRow)]
struct Entry {
    seq: i64,
    identity: Vec<u8>,
    kind: String,
    at_ms: i64,
}
#[derive(Debug)]
pub struct Event {
    pub sequence: i64,
    pub tenant: TenantId,
    pub kind: EventKind,
    pub at_ms: i64,
}
#[cfg(feature = "sqlite")]
async fn emit(tx: &mut Transaction<'_>, id: &TenantId, kind: EventKind) -> Result<()> {
    tx.query("INSERT INTO tenancy_lifecycle(identity,kind,at_ms) VALUES(?,?,?)")
        .bind(id.canonical_bytes())
        .bind(format!("{kind:?}"))
        .bind(now()?)
        .statement()
        .await?;
    Ok(())
}

#[cfg(feature = "sqlite")]
impl SqliteRegistry {
    /// Run once at trusted bootstrap, before enabling pool or maintenance APIs.
    pub async fn install_lifecycle(&self) -> Result<()> {
        self.transact(async |tx|{
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_lifecycle (
                seq INTEGER PRIMARY KEY AUTOINCREMENT, identity BLOB NOT NULL,
                kind TEXT NOT NULL, at_ms INTEGER NOT NULL)").statement().await?;
            tx.query("CREATE INDEX IF NOT EXISTS tenancy_lifecycle_tenant ON tenancy_lifecycle(identity,kind)").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_maintenance (
                identity BLOB PRIMARY KEY REFERENCES tenancy_registry(identity),
                enabled INTEGER NOT NULL CHECK(enabled IN (0,1)))").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_exceptions (
                digest BLOB PRIMARY KEY, identity BLOB NOT NULL,
                revision INTEGER NOT NULL, expires INTEGER NOT NULL)").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_pools (
                name TEXT PRIMARY KEY, binding TEXT NOT NULL)").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_slots (
                identity BLOB PRIMARY KEY, pool TEXT NOT NULL REFERENCES tenancy_pools(name),
                stage TEXT NOT NULL CHECK(stage IN ('preparing','ready','claiming','queued','active',
                'failed','retry','retired','purging','blocked','purged')),
                created INTEGER NOT NULL, changed INTEGER NOT NULL,
                external TEXT UNIQUE, request_id TEXT UNIQUE, fingerprint BLOB,
                profile TEXT NOT NULL, domain TEXT, link INTEGER NOT NULL DEFAULT 0,
                version INTEGER NOT NULL DEFAULT 1, evidence INTEGER)").statement().await?;
            tx.query("CREATE INDEX IF NOT EXISTS tenancy_slots_state ON tenancy_slots(pool,stage,created)").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_link_intents (
                identity BLOB PRIMARY KEY REFERENCES tenancy_slots(identity),
                enabled INTEGER NOT NULL CHECK(enabled IN (0,1)))").statement().await?;
            tx.query("CREATE TRIGGER IF NOT EXISTS tenancy_reserved BEFORE INSERT ON tenancy_registry
                WHEN EXISTS(SELECT 1 FROM tenancy_slots WHERE identity=NEW.identity AND stage!='active')
                BEGIN SELECT RAISE(ABORT,'reserved tenant identity'); END").statement().await?;
            tx.query("CREATE TRIGGER IF NOT EXISTS tenancy_retirement AFTER UPDATE OF active ON tenancy_registry
                WHEN OLD.active=1 AND NEW.active=0
                BEGIN
                  DELETE FROM tenancy_exceptions WHERE identity=NEW.identity;
                  DELETE FROM tenancy_maintenance WHERE identity=NEW.identity;
                  UPDATE tenancy_slots SET stage='retired', version=version+1,
                    changed=CAST(unixepoch('subsec')*1000 AS INTEGER) WHERE identity=NEW.identity;
                  INSERT INTO tenancy_lifecycle(identity,kind,at_ms)
                    VALUES(NEW.identity,'Retired',CAST(unixepoch('subsec')*1000 AS INTEGER));
                END").statement().await?;
            Ok(())
        }).await
    }

    /// Durable, ordered, committed events. Persist the last processed sequence
    /// after applying each notification idempotently.
    pub async fn lifecycle_events(&self, after: i64) -> Result<Vec<Event>> {
        self.transact(async |tx|{
            tx.query("SELECT seq,identity,kind,at_ms FROM tenancy_lifecycle WHERE seq>? ORDER BY seq LIMIT 256")
                .bind(after).select_as::<Entry>().await?.into_iter().map(|row|Ok(Event{
                    sequence:row.seq,tenant:TenantId::from_canonical_bytes(&row.identity)?,
                    kind:EventKind::decode(&row.kind)?,at_ms:row.at_ms,
                })).collect()
        }).await
    }
}
