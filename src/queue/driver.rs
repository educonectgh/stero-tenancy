use std::{sync::Arc, time::Duration};

use laravel::queue::{Driver, Failed, Job, JobId, QueueSizes, Reservation, ReservedJob};
use serde_json::{Value, json};

use super::{Envelope, EnvelopeJob, IdQueue, MAX_SEALED_BYTES, now, random_id, rejected};

/// A public Laravel driver adapter for a dedicated ID-only queue. The wrapped
/// driver must preserve payloads, native job IDs and reservation attempt counts.
#[derive(Clone)]
pub struct GuardedDriver<D> {
    pub(super) service: Arc<IdQueue>,
    pub(super) driver: D,
}

/// Reservation carrying only the sanitized wrapper or an unreadable failure.
pub struct GuardedReservation<R> {
    inner: R,
    service: Arc<IdQueue>,
    payload: String,
    claim: Option<Claim>,
}

struct Claim {
    id: JobId,
    dispatch: String,
    receipt: String,
}

struct WireJob<'a> {
    id: JobId,
    key: &'a str,
    sealed: &'a str,
    envelope: Envelope,
}

impl IdQueue {
    fn inspect<'a>(&self, payload: &'a Value, time: i64) -> Option<WireJob<'a>> {
        if payload.get("version")?.as_u64()? != 1
            || payload.get("job")?.as_str()? != EnvelopeJob::NAME
        {
            return None;
        }
        if payload.get("batch").is_some_and(|value| !value.is_null())
            || payload.get("chain").is_some_and(|value| !value.is_null())
        {
            return None;
        }
        let id = payload.get("id")?.as_str()?.parse().ok()?;
        let data = payload.get("data")?.as_object()?;
        if data.len() != 3 || !data.get("receipt")?.as_str()?.is_empty() {
            return None;
        }
        let key = data.get("key")?.as_str()?;
        let sealed = data.get("sealed")?.as_str()?;
        let envelope = self.open(key, sealed, time).ok()?;
        Some(WireJob {
            id,
            key,
            sealed,
            envelope,
        })
    }
}

impl WireJob<'_> {
    fn payload(&self, receipt: &str, time: i64) -> String {
        // Rebuild rather than forward framework workflow, retry, or context
        // fields. No embedded registration can reach Laravel on this queue.
        json!({
            "version": 1,
            "id": self.id.to_string(),
            "job": EnvelopeJob::NAME,
            "dispatched_at": time,
            "data": { "key": self.key, "sealed": self.sealed, "receipt": receipt },
        })
        .to_string()
    }
}

fn parse(payload: &str) -> Value {
    if payload.len() > MAX_SEALED_BYTES * 2 {
        return Value::Null;
    }
    serde_json::from_str(payload).unwrap_or(Value::Null)
}

impl<D: Driver> Driver for GuardedDriver<D> {
    type Job = GuardedReservation<D::Job>;

    async fn push(&self, queue: &str, payload: String, delay: Duration) -> laravel::Result<()> {
        let time = now()?;
        let payload = parse(&payload);
        let job = self.service.inspect(&payload, time).ok_or_else(rejected)?;
        if queue != self.service.queue {
            return Err(rejected());
        }
        self.driver.push(queue, job.payload("", time), delay).await
    }

    async fn reserve(&self, queues: &[String]) -> laravel::Result<Option<Self::Job>> {
        if queues != [self.service.queue.as_str()] {
            return Err(rejected());
        }
        let Some(inner) = self.driver.reserve(queues).await? else {
            return Ok(None);
        };
        let time = now()?;
        let original = parse(inner.payload());
        let mut payload = json!({ "id": original.get("id").and_then(Value::as_str)
            .and_then(|id| id.parse::<JobId>().ok()).map(|id| id.to_string()) })
        .to_string();
        let mut claim = None;
        if inner.queue() == self.service.queue
            && let Some(job) = self.service.inspect(&original, time)
        {
            let receipt = random_id()?;
            if self
                .service
                .claim(&job.envelope, job.id, inner.attempts(), &receipt)
                .await?
            {
                payload = job.payload(&receipt, time);
                claim = Some(Claim {
                    id: job.id,
                    dispatch: job.envelope.dispatch,
                    receipt,
                });
            }
        }
        Ok(Some(GuardedReservation {
            inner,
            service: self.service.clone(),
            payload,
            claim,
        }))
    }

    async fn clear(&self, queue: &str) -> laravel::Result<u64> {
        if queue != self.service.queue {
            return Err(rejected());
        }
        self.driver.clear(queue).await
    }

    async fn sizes(&self, queue: &str) -> laravel::Result<Option<QueueSizes>> {
        if queue != self.service.queue {
            return Err(rejected());
        }
        self.driver.sizes(queue).await
    }
}

impl<R: ReservedJob> ReservedJob for GuardedReservation<R> {
    fn queue(&self) -> &str {
        &self.service.queue
    }
    fn payload(&self) -> &str {
        &self.payload
    }
    fn attempts(&self) -> u32 {
        self.inner.attempts()
    }

    async fn renew(&self) -> laravel::Result<Reservation> {
        self.inner.renew().await
    }

    async fn delete(&self) -> laravel::Result<Reservation> {
        self.inner.delete().await
    }

    async fn release(&self, delay: Duration) -> laravel::Result<Reservation> {
        // Keep an unsettled dispatch closed. Laravel can requeue the transport
        // message, but it will be rejected before any handler on redelivery.
        if let Some(claim) = &self.claim {
            self.service
                .allow_retry(&claim.dispatch, claim.id, self.attempts(), &claim.receipt)
                .await?;
        }
        self.inner.release(delay).await
    }

    async fn fail(&self, error: &laravel::Error) -> laravel::Result<Failed> {
        if self.claim.is_none() {
            // Use Laravel's sanitized record instead of retaining the raw
            // payload in a backend that stores its own failures.
            return Ok(match self.inner.delete().await? {
                Reservation::Held => Failed::Removed,
                Reservation::Lost => Failed::Lost,
            });
        }
        self.inner.fail(error).await
    }
}
