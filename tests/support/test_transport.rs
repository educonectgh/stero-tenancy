// Process-local test broker shared by the Laravel worker fixtures.
use laravel::queue::{Driver, JobId, Reservation, ReservedJob};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
pub(super) struct Transport {
    pub(super) pending: Mutex<VecDeque<(String, u32)>>,
    pub(super) rejected: Mutex<Vec<JobId>>,
    pub(super) lose_release: bool,
}

pub(super) struct TestDriver {
    pub(super) transport: Arc<Transport>,
    pub(super) allowed_job: Option<&'static str>,
}

pub(super) struct Reserved {
    transport: Arc<Transport>,
    queue: String,
    payload: String,
    attempts: u32,
}

impl Driver for TestDriver {
    type Job = Reserved;

    async fn push(&self, _queue: &str, payload: String, delay: Duration) -> laravel::Result<()> {
        assert!(delay.is_zero());
        self.transport
            .pending
            .lock()
            .unwrap()
            .push_back((payload, 0));
        Ok(())
    }

    async fn reserve(&self, queues: &[String]) -> laravel::Result<Option<Reserved>> {
        assert_eq!(queues, ["proof"]);
        let Some((mut payload, attempts)) = self.transport.pending.lock().unwrap().pop_front()
        else {
            return Ok(None);
        };
        if let Some(allowed) = self.allowed_job {
            let header = serde_json::from_str::<Value>(&payload).unwrap_or(Value::Null);
            if header.get("job").and_then(Value::as_str) != Some(allowed) {
                let id = header
                    .get("id")
                    .and_then(Value::as_str)
                    .and_then(|id| id.parse::<JobId>().ok());
                self.transport.rejected.lock().unwrap().extend(id);
                // Laravel's unreadable-payload path records the failure before
                // resolving a job registration, including its failure hook.
                payload = json!({"id": id.map(|id| id.to_string())}).to_string();
            }
        }
        Ok(Some(Reserved {
            transport: self.transport.clone(),
            queue: queues[0].clone(),
            payload,
            attempts: attempts + 1,
        }))
    }

    async fn clear(&self, _queue: &str) -> laravel::Result<u64> {
        Ok(self.transport.pending.lock().unwrap().drain(..).count() as u64)
    }
}

impl ReservedJob for Reserved {
    fn queue(&self) -> &str {
        &self.queue
    }
    fn payload(&self) -> &str {
        &self.payload
    }
    fn attempts(&self) -> u32 {
        self.attempts
    }

    async fn renew(&self) -> laravel::Result<Reservation> {
        Ok(Reservation::Held)
    }
    async fn delete(&self) -> laravel::Result<Reservation> {
        Ok(Reservation::Held)
    }

    async fn release(&self, delay: Duration) -> laravel::Result<Reservation> {
        assert!(delay.is_zero());
        // Model a delivery that reappears when its reservation expires.
        self.transport
            .pending
            .lock()
            .unwrap()
            .push_back((self.payload.clone(), self.attempts));
        Ok(if self.transport.lose_release {
            Reservation::Lost
        } else {
            Reservation::Held
        })
    }
}
