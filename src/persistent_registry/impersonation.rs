//! Trusted central policy supplies authenticated actor and target identifiers.
//! A successful session check does not replace tenant admission.
use super::{RegistryRevision, SqliteRegistry};
use crate::ScopeError;
use laravel::{Result, db::Transaction};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy)]
pub struct Subject<'a> {
    pub owner: &'a RegistryRevision,
    pub actor: i64,
    pub user: i64,
}

/// Keep only in protected transport/session storage.
pub struct Secret(String);

mod http;
pub use http::{ActingAs, ActorGuard};
impl Secret {
    fn generate() -> Result<Self> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| ScopeError::Unavailable)?;
        Ok(Self(crate::resources::hex(&bytes)))
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

fn now() -> Result<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

async fn audit(tx: &mut Transaction<'_>, who: Subject<'_>, action: &str) -> Result<()> {
    tx.query("INSERT INTO tenancy_actor_events(identity,revision,actor,subject,action,at_ms) VALUES(?,?,?,?,?,?)")
        .bind(who.owner.tenant_id().canonical_bytes()).bind(who.owner.number()).bind(who.actor).bind(who.user).bind(action.to_owned()).bind(now()?).statement().await?;
    Ok(())
}

impl SqliteRegistry {
    pub async fn install_impersonation(&self) -> Result<()> {
        self.transact(async |tx|{
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_actor_tokens(digest BLOB PRIMARY KEY, identity BLOB NOT NULL, revision INTEGER NOT NULL, actor INTEGER NOT NULL, subject INTEGER NOT NULL, session INTEGER NOT NULL, expires INTEGER NOT NULL)").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_actor_events(seq INTEGER PRIMARY KEY, identity BLOB NOT NULL, revision INTEGER NOT NULL, actor INTEGER NOT NULL, subject INTEGER NOT NULL, action TEXT NOT NULL, at_ms INTEGER NOT NULL)").statement().await?;
            Ok(())
        }).await
    }

    async fn actor_owner(&self, tx: &mut Transaction<'_>, who: Subject<'_>) -> Result<()> {
        self.verify_store_revision(who.owner)?;
        let row = self
            .read_record(tx, who.owner.tenant_id())
            .await?
            .ok_or(ScopeError::Conflict)?;
        if !row.is_active() || row.revision() != who.owner || who.actor <= 0 || who.user <= 0 {
            return Err(ScopeError::Conflict.into());
        }
        Ok(())
    }

    pub async fn issue_impersonation(
        &self,
        who: Subject<'_>,
        ttl: Duration,
        permit: impl FnOnce(Subject<'_>) -> bool,
    ) -> Result<Secret> {
        self.transact(async |tx|{
            self.actor_owner(tx,who).await?;
            if ttl.as_millis()==0 || ttl>Duration::from_secs(900) || !permit(who){return Err(ScopeError::Conflict.into())}
            let secret=Secret::generate()?;
            tx.query("INSERT INTO tenancy_actor_tokens(digest,identity,revision,actor,subject,session,expires) VALUES(?,?,?,?,?,0,?)")
                .bind(Sha256::digest(secret.expose()).to_vec()).bind(who.owner.tenant_id().canonical_bytes()).bind(who.owner.number()).bind(who.actor).bind(who.user).bind(now()?+i64::try_from(ttl.as_millis())?).statement().await?;
            audit(tx,who,"issue").await?;
            Ok(secret)
        }).await
    }

    /// Rotate the bearer in the same conditional write that consumes it.
    /// The actor-bound session inherits the original absolute deadline.
    pub async fn redeem_impersonation(&self, who: Subject<'_>, token: &str) -> Result<Secret> {
        self.transact(async |tx|{
            self.actor_owner(tx,who).await?;
            let session=Secret::generate()?;
            let changed=tx.query("UPDATE tenancy_actor_tokens SET digest=?,session=1 WHERE digest=? AND identity=? AND revision=? AND actor=? AND subject=? AND session=0 AND expires>?")
                .bind(Sha256::digest(session.expose()).to_vec()).bind(Sha256::digest(token).to_vec()).bind(who.owner.tenant_id().canonical_bytes()).bind(who.owner.number()).bind(who.actor).bind(who.user).bind(now()?).update().await?;
            if changed!=1{return Err(ScopeError::Conflict.into())}
            audit(tx,who,"redeem").await?;
            Ok(session)
        }).await
    }

    pub async fn check_session(&self, who: Subject<'_>, session: &str) -> Result<()> {
        self.transact(async |tx|{
            self.actor_owner(tx,who).await?;
            let count=tx.query("SELECT COUNT(*) FROM tenancy_actor_tokens WHERE digest=? AND identity=? AND revision=? AND actor=? AND subject=? AND session=1 AND expires>?")
                .bind(Sha256::digest(session).to_vec()).bind(who.owner.tenant_id().canonical_bytes()).bind(who.owner.number()).bind(who.actor).bind(who.user).bind(now()?).scalar::<i64>().await?;
            if count!=Some(1){return Err(ScopeError::Conflict.into())}
            audit(tx,who,"access").await
        }).await
    }

    pub async fn revoke_impersonation(&self, who: Subject<'_>, secret: &str) -> Result<()> {
        self.verify_store_revision(who.owner)?;
        self.transact(async |tx|{
            let deleted=tx.query("DELETE FROM tenancy_actor_tokens WHERE digest=? AND identity=? AND revision=? AND actor=? AND subject=?")
                .bind(Sha256::digest(secret).to_vec()).bind(who.owner.tenant_id().canonical_bytes()).bind(who.owner.number()).bind(who.actor).bind(who.user).delete().await?;
            if deleted!=1{return Err(ScopeError::Conflict.into())}
            audit(tx,who,"revoke").await
        }).await
    }

    pub async fn purge_expired_impersonation(&self) -> Result<u64> {
        self.expired_impersonation(false).await
    }

    pub async fn expired_impersonation(&self, preview: bool) -> Result<u64> {
        self.transact(async |tx| {
            if preview {
                let count = tx
                    .query("SELECT COUNT(*) FROM tenancy_actor_tokens WHERE expires<=?")
                    .bind(now()?)
                    .scalar::<i64>()
                    .await?
                    .ok_or(ScopeError::Conflict)?;
                return Ok(count.try_into()?);
            }
            tx.query("DELETE FROM tenancy_actor_tokens WHERE expires<=?")
                .bind(now()?)
                .delete()
                .await
        })
        .await
    }
}
