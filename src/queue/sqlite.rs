//! Dedicated SQLite transport. Each reservation owns a random receipt.
//! A timed out worker cannot acknowledge another worker's delivery.
use super::{GuardedDriver, IdQueue, now, random_id, rejected};
use crate::persistent_registry::private_connection;
use laravel::{
    db::{self, Connection},
    queue::{Driver, LEASE, Reservation, ReservedJob},
};
use std::{path::Path, sync::Arc, time::Duration};

#[derive(Clone)]
pub struct SqliteTransport {
    connection: Connection,
    queue: String,
}

#[derive(db::FromRow)]
struct Message {
    id: i64,
    payload: String,
    attempts: i64,
}

pub struct Delivery {
    transport: SqliteTransport,
    message: Message,
    receipt: String,
}

fn deadline(delay: Duration) -> laravel::Result<i64> {
    now()?
        .checked_add(i64::try_from(delay.as_secs())?)
        .and_then(|n| n.checked_add(i64::from(delay.subsec_nanos() > 0)))
        .ok_or_else(rejected)
}

impl IdQueue {
    /// Install or re-open an explicitly provisioned central queue file.
    /// Only the guarded driver is returned. Use one dedicated file per service.
    pub async fn sqlite_driver(
        self: &Arc<Self>,
        path: &Path,
    ) -> laravel::Result<GuardedDriver<SqliteTransport>> {
        self.authority.registry().verifier()?.require_central()?;
        let connection = private_connection(path)?;
        let binding = serde_json::to_string(&(
            self.authority.registry().store_id(),
            &self.connection,
            &self.queue,
        ))?;
        crate::resources::bind_file(&connection, &binding, async |tx| {
            tx.query(
                "CREATE TABLE tenancy_transport (
                id INTEGER PRIMARY KEY AUTOINCREMENT, queue TEXT NOT NULL, payload TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0, available INTEGER NOT NULL, receipt TEXT
            )",
            )
            .statement()
            .await?;
            Ok(())
        })
        .await?;
        Ok(self.guard(SqliteTransport {
            connection,
            queue: self.queue.clone(),
        }))
    }
}

impl Driver for SqliteTransport {
    type Job = Delivery;
    async fn push(&self, queue: &str, payload: String, delay: Duration) -> laravel::Result<()> {
        if queue != self.queue {
            return Err(rejected());
        }
        self.connection
            .query("INSERT INTO tenancy_transport(queue,payload,available) VALUES (?,?,?)")
            .bind(queue)
            .bind(payload)
            .bind(deadline(delay)?)
            .statement()
            .await?;
        Ok(())
    }
    async fn reserve(&self, queues: &[String]) -> laravel::Result<Option<Delivery>> {
        if queues != [self.queue.as_str()] {
            return Err(rejected());
        }
        let receipt = random_id()?;
        let row = self.connection.query("UPDATE tenancy_transport SET attempts=attempts+1,receipt=?,available=?
            WHERE id=(SELECT id FROM tenancy_transport WHERE queue=? AND available<=? ORDER BY id LIMIT 1)
            RETURNING id,payload,attempts")
            .bind(&receipt)
            .bind(deadline(LEASE)?)
            .bind(&self.queue)
            .bind(now()?)
            .update_returning_as::<Message>()
            .await?;
        Ok(row.map(|message| Delivery {
            transport: self.clone(),
            message,
            receipt,
        }))
    }
    async fn clear(&self, queue: &str) -> laravel::Result<u64> {
        if queue != self.queue {
            return Err(rejected());
        }
        Ok(self
            .connection
            .query("DELETE FROM tenancy_transport WHERE queue=? AND receipt IS NULL")
            .bind(queue)
            .statement()
            .await?
            .rows_affected())
    }
}

fn held(count: u64) -> Reservation {
    if count == 1 {
        Reservation::Held
    } else {
        Reservation::Lost
    }
}

impl ReservedJob for Delivery {
    fn queue(&self) -> &str {
        &self.transport.queue
    }
    fn payload(&self) -> &str {
        &self.message.payload
    }
    fn attempts(&self) -> u32 {
        self.message.attempts.try_into().unwrap_or(u32::MAX)
    }
    async fn renew(&self) -> laravel::Result<Reservation> {
        let result = self
            .transport
            .connection
            .query(
                "UPDATE tenancy_transport SET available=? WHERE id=? AND receipt=? AND available>?",
            )
            .bind(deadline(LEASE)?)
            .bind(self.message.id)
            .bind(&self.receipt)
            .bind(now()?)
            .statement()
            .await?;
        Ok(held(result.rows_affected()))
    }
    async fn delete(&self) -> laravel::Result<Reservation> {
        Ok(held(
            self.transport
                .connection
                .query("DELETE FROM tenancy_transport WHERE id=? AND receipt=? AND available>?")
                .bind(self.message.id)
                .bind(&self.receipt)
                .bind(now()?)
                .statement()
                .await?
                .rows_affected(),
        ))
    }
    async fn release(&self, delay: Duration) -> laravel::Result<Reservation> {
        let result = self
            .transport
            .connection
            .query(
                "UPDATE tenancy_transport SET receipt=NULL,available=?
             WHERE id=? AND receipt=? AND available>?",
            )
            .bind(deadline(delay)?)
            .bind(self.message.id)
            .bind(&self.receipt)
            .bind(now()?)
            .statement()
            .await?;
        Ok(held(result.rows_affected()))
    }
}
