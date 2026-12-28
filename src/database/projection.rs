//! Durable tenant-side projection with a monotonic version fence.
//! Use a dedicated application-provisioned table per stable resource type.
use super::*;
use crate::persistent_registry::sync::{Delivery, GlobalId};

#[derive(laravel::db::FromRow)]
struct Row {
    global_key: String,
    version: i64,
    body: String,
}

impl TenantConnection {
    /// Apply a trusted registry delivery to an application pivot under
    /// durable admission. The table must have a unique integer id, a unique
    /// text global_key, bigint version and text body. Keep tombstones so a
    /// delayed older job cannot recreate deleted data. Acknowledge centrally
    /// only after the outermost transaction has committed.
    pub async fn apply_projection(
        &self,
        table: &str,
        key: GlobalId,
        event: &Delivery,
    ) -> laravel::Result<bool> {
        if event.owner != self.fence.as_ref().ok_or(ScopeError::Conflict)?.revision
            || event.key.kind() != key.kind()
            || event.key.value() != key.value()
            || event.local_id <= 0
            || event.version <= 0
        {
            return Err(ScopeError::Conflict.into());
        }
        let global_key = format!("{}:{}", key.kind(), key.value());
        let body = serde_json::to_string(&(&event.state, &event.fields))?;
        self.transaction(async |conn| {
            match conn.find::<Row>(table, event.local_id).await? {
                None => {
                    conn.insert(
                        table,
                        [
                            ("id".into(), event.local_id.into()),
                            ("global_key".into(), global_key.as_str().into()),
                            ("version".into(), event.version.into()),
                            ("body".into(), body.as_str().into()),
                        ],
                    )
                    .await?;
                }
                Some(row) => {
                    if row.global_key != global_key || row.version > event.version {
                        return Err(ScopeError::Conflict.into());
                    }
                    if row.version == event.version {
                        return if row.body == body {
                            Ok(false)
                        } else {
                            Err(ScopeError::Conflict.into())
                        };
                    }
                    let changed = conn
                        .table(table)?
                        .filter(col("id").eq(event.local_id))
                        .filter(col("global_key").eq(global_key.as_str()))
                        .filter(col("version").eq(row.version))
                        .update(
                            Values::new()
                                .set("version", event.version)
                                .set("body", body.as_str()),
                        )
                        .await?;
                    if conn.direct_affected_count(changed).await? != 1 {
                        return Err(ScopeError::Conflict.into());
                    }
                }
            }
            Ok(true)
        })
        .await
    }
}
