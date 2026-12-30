use std::time::Duration;

use laravel::{db::Transaction, queue::JobId};

use super::{Envelope, IdQueue, now, rejected};
use crate::{durable::RegistryHandle, run_central};
use laravel::db::Driver;

impl RegistryHandle {
    async fn replay<T>(
        &self,
        operation: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        match self {
            Self::Legacy(store) => store.transact(operation).await,
            Self::Native(store) => store.transact(true, operation).await,
        }
    }
}

// Provision with the schema owner. The restricted V5 writer never runs DDL.
#[allow(dead_code)]
pub(crate) async fn install_native(db: &laravel::db::Connection) -> laravel::Result<()> {
    for sql in replay_schema(db.driver()) {
        db.query(sql).unprepared().await?;
    }
    Ok(())
}

fn replay_schema(driver: Driver) -> [&'static str; 3] {
    [
        "CREATE TABLE IF NOT EXISTS tenancy_queue_dispatches (
        dispatch VARCHAR(36) PRIMARY KEY, native_job VARCHAR(64) NOT NULL,
        attempt BIGINT NOT NULL, receipt VARCHAR(36) NOT NULL, expires BIGINT NOT NULL,
        state VARCHAR(16) NOT NULL CHECK (state IN ('reserved','running','retryable','released'))
    )",
        match driver {
            Driver::Postgres => {
                "CREATE TABLE IF NOT EXISTS tenancy_queue_unique(fingerprint BYTEA PRIMARY KEY, dispatch VARCHAR(36) NOT NULL, expires BIGINT NOT NULL)"
            }
            Driver::Sqlite => {
                "CREATE TABLE IF NOT EXISTS tenancy_queue_unique(fingerprint BLOB PRIMARY KEY, dispatch VARCHAR(36) NOT NULL, expires BIGINT NOT NULL)"
            }
            _ => {
                "CREATE TABLE IF NOT EXISTS tenancy_queue_unique(fingerprint BINARY(32) PRIMARY KEY, dispatch VARCHAR(36) NOT NULL, expires BIGINT NOT NULL)"
            }
        },
        "CREATE TABLE IF NOT EXISTS tenancy_queue_steps(
        dispatch VARCHAR(36) NOT NULL,step BIGINT NOT NULL,PRIMARY KEY(dispatch,step)
    )",
    ]
}

enum ClaimState {
    Claimed,
    Rejected,
    AwaitingRelease,
}

impl IdQueue {
    /// Install the replay table in the central registry under explicit authority.
    /// The transport schema is installed separately by its driver.
    pub async fn install(&self) -> laravel::Result<()> {
        self.authority
            .registry()
            .legacy()?
            .transact(async |tx| {
                for sql in replay_schema(tx.driver()) {
                    tx.query(sql).statement().await?;
                }
                Ok(())
            })
            .await
    }

    pub(super) async fn completed(
        &self,
        dispatch: &str,
        index: i64,
        record: bool,
    ) -> laravel::Result<bool> {
        let registry = self.authority.registry();
        let revision = self.authority.dispatch_revision().await?;
        let owner = registry.verifier()?.snapshot_tenant(revision.tenant_id())?;
        owner.require_current()?;
        let work = async |tx: &mut Transaction<'_>| {
            if record {
                tx.query(match tx.driver() {
                    Driver::Postgres => {
                        "INSERT INTO tenancy_queue_steps(dispatch,step) VALUES($1,$2)"
                    }
                    _ => "INSERT INTO tenancy_queue_steps(dispatch,step) VALUES(?,?)",
                })
                .bind(dispatch)
                .bind(index)
                .statement()
                .await?;
                return Ok(true);
            }
            Ok(tx
                .query(match tx.driver() {
                    Driver::Postgres => {
                        "SELECT step FROM tenancy_queue_steps WHERE dispatch=$1 AND step=$2"
                    }
                    _ => "SELECT step FROM tenancy_queue_steps WHERE dispatch=? AND step=?",
                })
                .bind(dispatch)
                .bind(index)
                .scalar::<i64>()
                .await?
                .is_some())
        };
        match registry {
            RegistryHandle::Legacy(store) => store.tenant_transaction(&owner, work).await,
            RegistryHandle::Native(store) => {
                store
                    .lease_transaction(&owner, &revision, async |tx| {
                        store.active_for_lease(tx, &revision).await?;
                        work(tx).await
                    })
                    .await
            }
        }
    }

    async fn replay_transaction<T>(
        &self,
        operation: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        run_central(
            self.authority.grant_central()?,
            self.authority.registry().replay(operation),
        )
        .await?
    }

    pub(super) async fn claim(
        &self,
        envelope: &Envelope,
        native: JobId,
        attempt: u32,
        receipt: &str,
    ) -> laravel::Result<bool> {
        let native = native.to_string();
        // A zero-delay redelivery may arrive after the transport acknowledges
        // release but before the prior worker records it in the registry.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        loop {
            match self
                .claim_delivery(envelope, &native, attempt, receipt)
                .await?
            {
                ClaimState::Claimed => return Ok(true),
                ClaimState::Rejected => return Ok(false),
                ClaimState::AwaitingRelease if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                ClaimState::AwaitingRelease => return Ok(false),
            }
        }
    }

    async fn claim_delivery(
        &self,
        envelope: &Envelope,
        native: &str,
        attempt: u32,
        receipt: &str,
    ) -> laravel::Result<ClaimState> {
        self.replay_transaction(async |tx| {
            if envelope.expires <= now()? {
                return Ok(ClaimState::Rejected);
            }
            let result = if attempt == 1 {
                tx.query(match tx.driver() {
                    Driver::Postgres => "INSERT INTO tenancy_queue_dispatches (dispatch, native_job, attempt, receipt, expires, state)
                    VALUES ($1, $2, 1, $3, $4, 'reserved') ON CONFLICT(dispatch) DO NOTHING",
                    Driver::MySql | Driver::MariaDb => "INSERT IGNORE INTO tenancy_queue_dispatches (dispatch, native_job, attempt, receipt, expires, state)
                    VALUES (?, ?, 1, ?, ?, 'reserved')",
                    _ => "INSERT INTO tenancy_queue_dispatches (dispatch, native_job, attempt, receipt, expires, state)
                    VALUES (?, ?, 1, ?, ?, 'reserved') ON CONFLICT(dispatch) DO NOTHING",
                })
                    .bind(&envelope.dispatch)
                    .bind(native)
                    .bind(receipt)
                    .bind(envelope.expires)
                    .statement().await?
            } else {
                tx.query(match tx.driver() {
                    Driver::Postgres => "UPDATE tenancy_queue_dispatches SET attempt = $1, receipt = $2, state = 'reserved'
                    WHERE dispatch = $3 AND native_job = $4 AND attempt = $5 AND expires = $6 AND state = 'released'",
                    _ => "UPDATE tenancy_queue_dispatches SET attempt = ?, receipt = ?, state = 'reserved'
                    WHERE dispatch = ? AND native_job = ? AND attempt = ? AND expires = ? AND state = 'released'",
                })
                    .bind(i64::from(attempt))
                    .bind(receipt)
                    .bind(&envelope.dispatch)
                    .bind(native)
                    .bind(i64::from(attempt) - 1)
                    .bind(envelope.expires)
                    .statement().await?
            };
            if result.rows_affected() == 1 {
                if envelope.unique && !Self::reserve_unique(tx,envelope,attempt).await? {
                    return Ok(ClaimState::Rejected);
                }
                return Ok(ClaimState::Claimed);
            }
            if attempt > 1 {
                let awaiting_release = tx.query(match tx.driver() {
                    Driver::Postgres => "SELECT 1::BIGINT FROM tenancy_queue_dispatches
                    WHERE dispatch = $1 AND native_job = $2 AND attempt = $3 AND expires = $4 AND state = 'retryable'",
                    _ => "SELECT 1 FROM tenancy_queue_dispatches
                    WHERE dispatch = ? AND native_job = ? AND attempt = ? AND expires = ? AND state = 'retryable'",
                })
                    .bind(&envelope.dispatch)
                    .bind(native)
                    .bind(i64::from(attempt) - 1)
                    .bind(envelope.expires).scalar::<i64>().await?;
                if awaiting_release.is_some() {
                    return Ok(ClaimState::AwaitingRelease);
                }
            }
            Ok(ClaimState::Rejected)
        })
        .await
    }

    async fn reserve_unique(
        tx: &mut Transaction<'_>,
        envelope: &Envelope,
        attempt: u32,
    ) -> laravel::Result<bool> {
        use sha2::{Digest, Sha256};
        let fingerprint = Sha256::digest(serde_json::to_vec(&(
            &envelope.connection,
            &envelope.queue,
            &envelope.operation,
            &envelope.target,
            &envelope.ids,
        ))?)
        .to_vec();
        if attempt == 1 {
            tx.query(match tx.driver() {
                Driver::Postgres => "DELETE FROM tenancy_queue_unique WHERE expires<=$1",
                _ => "DELETE FROM tenancy_queue_unique WHERE expires<=?",
            })
            .bind(now()?)
            .delete()
            .await?;
            tx.query(match tx.driver(){
                Driver::Postgres=>"INSERT INTO tenancy_queue_unique(fingerprint,dispatch,expires) VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
                Driver::MySql|Driver::MariaDb=>"INSERT IGNORE INTO tenancy_queue_unique(fingerprint,dispatch,expires) VALUES(?,?,?)",
                _=>"INSERT INTO tenancy_queue_unique(fingerprint,dispatch,expires) VALUES(?,?,?) ON CONFLICT DO NOTHING",
            }).bind(fingerprint.clone()).bind(&envelope.dispatch).bind(envelope.expires).statement().await?;
        }
        let dispatch = tx
            .query(match tx.driver() {
                Driver::Postgres => {
                    "SELECT dispatch FROM tenancy_queue_unique WHERE fingerprint=$1"
                }
                _ => "SELECT dispatch FROM tenancy_queue_unique WHERE fingerprint=?",
            })
            .bind(fingerprint)
            .scalar::<String>()
            .await?;
        Ok(dispatch.as_ref() == Some(&envelope.dispatch))
    }

    async fn transition(
        &self,
        dispatch: &str,
        native: JobId,
        attempt: u32,
        receipt: &str,
        from: &str,
        to: &str,
    ) -> laravel::Result<bool> {
        let native = native.to_string();
        self.replay_transaction(async |tx| {
            let result = tx.query(match tx.driver() {
                    Driver::Postgres => "UPDATE tenancy_queue_dispatches SET state = $1
                WHERE dispatch = $2 AND native_job = $3 AND attempt = $4 AND receipt = $5 AND state = $6 AND expires > $7",
                    _ => "UPDATE tenancy_queue_dispatches SET state = ?
                WHERE dispatch = ? AND native_job = ? AND attempt = ? AND receipt = ? AND state = ? AND expires > ?",
                })
                    .bind(to)
                    .bind(dispatch)
                    .bind(&native)
                    .bind(i64::from(attempt))
                    .bind(receipt)
                    .bind(from)
                    .bind(now()?)
                    .statement().await?;
            Ok(result.rows_affected() == 1)
        })
        .await
    }

    pub(super) async fn begin(
        &self,
        dispatch: &str,
        native: JobId,
        attempt: u32,
        receipt: &str,
    ) -> laravel::Result<()> {
        if receipt.is_empty()
            || !self
                .transition(dispatch, native, attempt, receipt, "reserved", "running")
                .await?
        {
            return Err(rejected());
        }
        Ok(())
    }

    pub(super) async fn mark_retryable(
        &self,
        dispatch: &str,
        native: JobId,
        attempt: u32,
        receipt: &str,
    ) -> laravel::Result<()> {
        if !self
            .transition(dispatch, native, attempt, receipt, "running", "retryable")
            .await?
        {
            return Err(rejected());
        }
        Ok(())
    }

    pub(super) async fn allow_retry(
        &self,
        dispatch: &str,
        native: JobId,
        attempt: u32,
        receipt: &str,
    ) -> laravel::Result<bool> {
        self.transition(dispatch, native, attempt, receipt, "retryable", "released")
            .await
    }
}
