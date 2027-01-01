use super::*;
use crate::{
    durable::{DurableAuthority, run_durable_tenant},
    queue::{IdQueue, JobScope, TerminalHandlerError},
};
use std::{num::NonZeroU32, sync::Arc};

/// An observation of an unresolved delivery for use in offline review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncClaim {
    revision: i64,
    version: i64,
    key: GlobalId,
    target: RegistryRevision,
    generation: i64,
}

impl SyncClaim {
    pub fn revision(&self) -> i64 {
        self.revision
    }

    pub fn version(&self) -> i64 {
        self.version
    }
}

#[derive(laravel::db::FromRow)]
struct ClaimRow {
    revision: i64,
    version: i64,
    generation: i64,
}

/// Register one fixed type and policy. A durable claim serializes each
/// destination across workers. The callback must be idempotent by version.
pub fn listen<F, Fut>(
    queue: &mut IdQueue,
    authority: Arc<DurableAuthority>,
    kind: &'static str,
    permit: impl Fn(GlobalId, &RegistryRevision) -> bool + Send + Sync + 'static,
    apply: F,
) -> Result<()>
where
    F: Fn(GlobalId, Delivery) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    if !valid(kind) || !queue.sync_registry().same(authority.registry()) {
        return Err(ScopeError::Conflict.into());
    }
    let apply = Arc::new(apply);
    let permit = Arc::new(permit);
    let pipeline = queue.sync_pipeline();
    queue.register(
        &format!("sync.{kind}.v1"),
        JobScope::Central,
        move |input| {
            let authority = authority.clone();
            let apply = apply.clone();
            let permit = permit.clone();
            let pipeline = pipeline.clone();
            async move {
                let [target, key, version, revision] = input.ids.as_slice() else {
                    return Err(ScopeError::Conflict.into());
                };
                let key = GlobalId::new(kind, key.as_str().parse()?)?;
                let version = version.as_str().parse()?;
                let candidate = authority.observe(target).await?;
                let owner = candidate.revision().clone();
                if owner.number() != revision.as_str().parse::<i64>()? || !permit(key, &owner) {
                    return Err(ScopeError::Conflict.into());
                }
                let grant = authority.authorize(candidate)?;
                let registry = authority.registry().projections();
                let Some(event) = registry.claim_sync(key, &owner, version).await? else {
                    return Ok(());
                };
                let version = event.version;
                let deletion_force = event.deletion_force();
                let result = run_durable_tenant(grant, async {
                    let work = async { apply(key, event).await };
                    let result = match pipeline {
                        Some(pipeline) => pipeline.run_current(work).await?,
                        None => work.await,
                    };
                    // Outer errors preserve uncertain native effects across the
                    // nested tenant to central queue transition.
                    authority.require_settled_execution().await?;
                    Ok(result)
                })
                .await;
                match result {
                    Ok(Ok(())) => {
                        if registry
                            .finish_sync(key, &owner, version, true)
                            .await
                            .is_err()
                        {
                            registry
                                .note_sync_failure(key, &owner, version, "acknowledge")
                                .await;
                            return Err(TerminalHandlerError.into());
                        }
                        notify_applied(key, &owner, version, deletion_force).await;
                        Ok(())
                    }
                    Ok(Err(_)) => {
                        if registry
                            .finish_sync(key, &owner, version, false)
                            .await
                            .is_err()
                        {
                            registry
                                .note_sync_failure(key, &owner, version, "apply")
                                .await;
                            return Err(TerminalHandlerError.into());
                        }
                        Err(ScopeError::Conflict.into())
                    }
                    Err(_) => {
                        registry
                            .note_sync_failure(key, &owner, version, "unsettled")
                            .await;
                        Err(TerminalHandlerError.into())
                    }
                }
            }
        },
    )
}

impl Projections<'_> {
    pub(in crate::persistent_registry) async fn claim_sync(
        &self,
        key: GlobalId,
        target: &RegistryRevision,
        version: i64,
    ) -> Result<Option<Delivery>> {
        self.require_central()?;
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => store.register_worker()?,
            Self::Native(store) => store.register_worker()?,
        }
        self.transact(async |tx| {
            ensure_unclaimed(tx, key, target).await?;
            let event = self.pending_sync_in(tx, key, target, Some(version)).await?;
            if let Some(event) = &event {
                tx.query(match tx.driver(){
                Driver::Postgres=>"INSERT INTO tenancy_sync_claims(kind,global_id,identity,revision,version) VALUES($1,$2,$3,$4,$5)",
                _=>"INSERT INTO tenancy_sync_claims(kind,global_id,identity,revision,version) VALUES(?,?,?,?,?)",
            })
                    .bind(key.kind).bind(key.key.to_be_bytes().to_vec()).bind(target.tenant_id().canonical_bytes())
                    .bind(target.number()).bind(event.version).statement().await?;
            }
            Ok(event)
        }).await
    }

    async fn finish_sync(
        &self,
        key: GlobalId,
        target: &RegistryRevision,
        version: i64,
        applied: bool,
    ) -> Result<()> {
        self.transact(async |tx| {
            remove_claim(tx, key, target, target.number(), version).await?;
            if applied {
                self.sync_owner(tx, target).await?;
                acknowledge_link(tx, key, target, version).await?;
            } else {
                journal(tx, key, target, version, "apply", None).await?;
            }
            Ok(())
        })
        .await
    }

    async fn note_sync_failure(
        &self,
        key: GlobalId,
        target: &RegistryRevision,
        version: i64,
        phase: &str,
    ) {
        // If the journal itself is unavailable, the committed claim remains
        // as the recovery record. Never discard it on this path.
        let _ = self
            .transact(async |tx| journal(tx, key, target, version, phase, None).await)
            .await;
    }
}
impl Projections<'_> {
    pub(super) async fn sync_claim(
        &self,
        key: GlobalId,
        target: &RegistryRevision,
    ) -> Result<Option<SyncClaim>> {
        self.transact(async |tx| {
            self.require_sync_review_target(tx, target, false).await?;
            read_claim(tx, key, target).await
        })
        .await
    }

    /// Release a quarantined delivery only after all workers stop and an
    /// authorized operator reconciles the actual destination state.
    /// Pass the current registry observation and the exact recorded claim.
    pub(super) async fn review_sync_claim(
        &self,
        key: GlobalId,
        target: &RegistryRevision,
        claim: &SyncClaim,
        evidence: NonZeroU32,
    ) -> Result<()> {
        self.require_central()?;
        let _guard = match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => store.lock_stopped_workers()?,
            Self::Native(store) => store.lock_stopped_workers()?,
        };
        self.transact(async |tx| {
            self.require_sync_review_target(tx, target, true).await?;
            if read_claim(tx, key, target).await?.as_ref() != Some(claim) {
                return Err(ScopeError::Conflict.into());
            }
            remove_claim(tx, key, target, claim.revision, claim.version).await?;
            journal(tx, key, target, claim.version, "reviewed", Some(evidence)).await
        })
        .await
    }

    async fn require_sync_review_target(
        &self,
        tx: &mut Transaction<'_>,
        target: &RegistryRevision,
        reviewing: bool,
    ) -> Result<()> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => {
                store.verify_store_revision(target)?;
                let record = store
                    .read_record(tx, target.tenant_id())
                    .await?
                    .filter(|record| record.revision() == target)
                    .ok_or(ScopeError::Conflict)?;
                if reviewing {
                    store
                        .check_drained(tx, target, record.is_active(), None)
                        .await?;
                }
            }
            Self::Native(store) => {
                store
                    .require_sync_review_target(tx, target, reviewing)
                    .await?;
            }
        }
        Ok(())
    }
}

async fn read_claim(
    tx: &mut Transaction<'_>,
    key: GlobalId,
    target: &RegistryRevision,
) -> Result<Option<SyncClaim>> {
    // An unsettled delivery can be claimed again only after a failed apply or
    // a review. Both release paths append to this journal in the same transaction.
    let row = tx.query(match tx.driver() {
        Driver::Postgres => "SELECT c.revision,c.version,(SELECT COUNT(*) FROM tenancy_sync_failures f WHERE f.kind=c.kind AND f.global_id=c.global_id AND f.identity=c.identity) AS generation FROM tenancy_sync_claims c WHERE c.kind=$1 AND c.global_id=$2 AND c.identity=$3",
        _ => "SELECT c.revision,c.version,(SELECT COUNT(*) FROM tenancy_sync_failures f WHERE f.kind=c.kind AND f.global_id=c.global_id AND f.identity=c.identity) AS generation FROM tenancy_sync_claims c WHERE c.kind=? AND c.global_id=? AND c.identity=?",
    })
        .bind(key.kind)
        .bind(key.key.to_be_bytes().to_vec())
        .bind(target.tenant_id().canonical_bytes())
        .select_one_as::<ClaimRow>()
        .await?;
    Ok(row.map(|row| SyncClaim {
        revision: row.revision,
        version: row.version,
        generation: row.generation,
        key,
        target: target.clone(),
    }))
}

async fn remove_claim(
    tx: &mut Transaction<'_>,
    key: GlobalId,
    target: &RegistryRevision,
    revision: i64,
    version: i64,
) -> Result<()> {
    let count = tx.query(match tx.driver(){
                Driver::Postgres=>"DELETE FROM tenancy_sync_claims WHERE kind=$1 AND global_id=$2 AND identity=$3 AND revision=$4 AND version=$5",
                _=>"DELETE FROM tenancy_sync_claims WHERE kind=? AND global_id=? AND identity=? AND revision=? AND version=?",
            })
        .bind(key.kind).bind(key.key.to_be_bytes().to_vec()).bind(target.tenant_id().canonical_bytes())
        .bind(revision).bind(version).delete().await?;
    if count != 1 {
        return Err(ScopeError::Conflict.into());
    }
    Ok(())
}

async fn journal(
    tx: &mut Transaction<'_>,
    key: GlobalId,
    target: &RegistryRevision,
    version: i64,
    phase: &str,
    evidence: Option<NonZeroU32>,
) -> Result<()> {
    tx.query(match tx.driver(){
                Driver::Postgres=>"INSERT INTO tenancy_sync_failures(kind,global_id,identity,version,phase,evidence) VALUES($1,$2,$3,$4,$5,$6)",
                _=>"INSERT INTO tenancy_sync_failures(kind,global_id,identity,version,phase,evidence) VALUES(?,?,?,?,?,?)",
            })
        .bind(key.kind).bind(key.key.to_be_bytes().to_vec()).bind(target.tenant_id().canonical_bytes())
        .bind(version).bind(phase).bind(evidence.map(|value| i64::from(value.get()))).statement().await?;
    Ok(())
}

#[cfg(feature = "sqlite")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistent_registry::{
        DatabaseEventError, DatabaseOperation, RegistryError, ReviewedOutcome, database_events,
    };
    use crate::{Authority, persistent_registry::TenantMetadata, run_central};

    #[tokio::test]
    async fn offline_review_matches_an_exact_claim_after_rotation() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let issuer = Authority::new();
        let tenant = "school-a".parse::<TenantId>()?;
        let key = GlobalId::new("profile", 42)?;
        let evidence = NonZeroU32::new(7).unwrap();
        run_central(issuer.grant_central()?, async {
            let registry = SqliteRegistry::create_sqlite(
                &issuer.verifier(), directory.path().join("registry.sqlite"),
            ).await?;
            registry.install_sync().await?;
            let old = registry.create(&tenant, &TenantMetadata::default()).await?;
            registry.transact(async |tx| {
                tx.query("INSERT INTO tenancy_sync_claims(kind,global_id,identity,revision,version) VALUES(?,?,?,?,2)")
                    .bind(key.kind).bind(key.key.to_be_bytes().to_vec())
                    .bind(tenant.canonical_bytes()).bind(old.revision().number()).statement().await?;
                Ok(())
            }).await?;
            let current = registry.rotate(old.revision()).await?;
            let claim = registry.sync_claim(key, current.revision()).await?.unwrap();
            assert_eq!((claim.revision, claim.version), (old.revision().number(), 2));
            assert!(registry.review_sync_claim(key, old.revision(), &claim, evidence).await.is_err());
            let wrong = SyncClaim { version: 3, ..claim.clone() };
            assert!(registry.review_sync_claim(key, current.revision(), &wrong, evidence).await.is_err());
            registry.install_database_events().await?;
            registry.transact(async |tx| {
                tx.query("INSERT INTO tenancy_registry_leases(lease_id,identity,revision,kind,parent) VALUES('sync-review-lease',?,?,0,'')")
                    .bind(tenant.canonical_bytes()).bind(current.revision().number()).statement().await?;
                Ok(())
            }).await?;
            assert_eq!(
                registry.review_sync_claim(key, current.revision(), &claim, evidence)
                    .await.unwrap_err().downcast_ref::<RegistryError>(),
                Some(&RegistryError::DrainPending)
            );
            registry.transact(async |tx| {
                tx.query("DELETE FROM tenancy_registry_leases WHERE lease_id='sync-review-lease'")
                    .statement().await?;
                Ok(())
            }).await?;
            let receipt = registry.transact(async |tx| {
                database_events::reserve_offline_receipt(
                    tx, current.revision(), DatabaseOperation::Seed,
                ).await
            }).await?;
            assert_eq!(
                registry.review_sync_claim(key, current.revision(), &claim, evidence)
                    .await.unwrap_err().downcast_ref::<DatabaseEventError>(),
                Some(&DatabaseEventError::PendingReview)
            );
            assert_eq!(registry.sync_claim(key, current.revision()).await?.as_ref(), Some(&claim));
            registry.review_database_event(current.revision(), receipt, ReviewedOutcome::NoEffect, evidence).await?;
            registry.review_sync_claim(key, current.revision(), &claim, evidence).await?;
            assert_eq!(registry.sync_claim(key, current.revision()).await?, None);
            let receipt = registry.transact(async |tx| {
                tx.query("SELECT evidence FROM tenancy_sync_failures WHERE phase='reviewed'")
                    .scalar::<i64>().await
            }).await?;
            assert_eq!(receipt, Some(7));
            registry.transact(async |tx| {
                tx.query("INSERT INTO tenancy_sync_claims(kind,global_id,identity,revision,version) VALUES(?,?,?,?,2)")
                    .bind(key.kind).bind(key.key.to_be_bytes().to_vec())
                    .bind(tenant.canonical_bytes()).bind(claim.revision).statement().await?;
                Ok(())
            }).await?;
            let replacement = registry.sync_claim(key, current.revision()).await?.unwrap();
            assert_ne!(replacement, claim);
            assert!(registry.review_sync_claim(key, current.revision(), &claim, evidence).await.is_err());
            assert_eq!(registry.sync_claim(key, current.revision()).await?.as_ref(), Some(&replacement));
            registry.review_sync_claim(key, current.revision(), &replacement, evidence).await?;
            Ok(())
        }).await?
    }
}
