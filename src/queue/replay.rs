use laravel::{db::Transaction, queue::JobId};

use super::{Envelope, IdQueue, now, rejected};
use crate::run_central;

impl IdQueue {
    /// Install the replay table in the central registry under explicit authority.
    /// The transport schema is installed separately by its driver.
    pub async fn install(&self) -> laravel::Result<()> {
        self.authority.registry().transact(async |tx| {
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_queue_dispatches (
                dispatch TEXT PRIMARY KEY,
                native_job TEXT NOT NULL,
                attempt INTEGER NOT NULL,
                receipt TEXT NOT NULL,
                expires INTEGER NOT NULL,
                state TEXT NOT NULL CHECK (state IN ('reserved', 'running', 'retryable', 'released'))
            )").statement().await?;
            tx.query("CREATE TABLE IF NOT EXISTS tenancy_queue_steps (
                dispatch TEXT NOT NULL, step INTEGER NOT NULL, PRIMARY KEY(dispatch,step)
            )").statement().await?;
            Ok(())
        }).await
    }

    pub(super) async fn completed(
        &self,
        dispatch: &str,
        index: i64,
        record: bool,
    ) -> laravel::Result<bool> {
        let registry = self.authority.registry();
        let owner = registry
            .verifier()
            .snapshot_tenant(&crate::current_tenant()?)?;
        owner.require_current()?;
        registry
            .tenant_transaction(&owner, async |tx| {
                if record {
                    tx.query("INSERT INTO tenancy_queue_steps(dispatch,step) VALUES(?,?)")
                        .bind(dispatch)
                        .bind(index)
                        .statement()
                        .await?;
                    return Ok(true);
                }
                Ok(tx
                    .query("SELECT step FROM tenancy_queue_steps WHERE dispatch=? AND step=?")
                    .bind(dispatch)
                    .bind(index)
                    .scalar::<i64>()
                    .await?
                    .is_some())
            })
            .await
    }

    async fn replay_transaction<T>(
        &self,
        operation: impl AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        run_central(
            self.authority.grant_central()?,
            self.authority.registry().transact(operation),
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
        self.replay_transaction(async |tx| {
            let time = now()?;
            if envelope.expires <= time {
                return Ok(false);
            }
            let result = if attempt == 1 {
                tx.query("INSERT INTO tenancy_queue_dispatches (dispatch, native_job, attempt, receipt, expires, state)
                    VALUES (?, ?, 1, ?, ?, 'reserved') ON CONFLICT(dispatch) DO NOTHING")
                    .bind(&envelope.dispatch).bind(&native).bind(receipt).bind(envelope.expires)
                    .statement().await?
            } else {
                tx.query("UPDATE tenancy_queue_dispatches SET attempt = ?, receipt = ?, state = 'reserved'
                    WHERE dispatch = ? AND native_job = ? AND attempt = ? AND expires = ? AND state = 'released'")
                    .bind(i64::from(attempt)).bind(receipt).bind(&envelope.dispatch).bind(&native)
                    .bind(i64::from(attempt) - 1).bind(envelope.expires).statement().await?
            };
            Ok(result.rows_affected() == 1)
        }).await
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
            let result = tx.query("UPDATE tenancy_queue_dispatches SET state = ?
                WHERE dispatch = ? AND native_job = ? AND attempt = ? AND receipt = ? AND state = ? AND expires > ?")
                .bind(to).bind(dispatch).bind(&native).bind(i64::from(attempt)).bind(receipt).bind(from).bind(now()?)
                .statement().await?;
            Ok(result.rows_affected() == 1)
        }).await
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
