//! Database search over the explicitly bound tenant's application index.
use super::*;

pub struct SearchIndex {
    connection: TenantConnection,
    table: String,
}

impl TenantDatabases {
    /// Only trusted application configuration supplies the index prefix.
    /// Provision `search_<prefix>(id INTEGER PRIMARY KEY, body TEXT NOT NULL)`.
    pub fn search_index(&self, prefix: &str) -> laravel::Result<SearchIndex> {
        if prefix.is_empty() || prefix.len() > 40 || !prefix.bytes().all(|c| c.is_ascii_lowercase())
        {
            return Err(ScopeError::Conflict.into());
        }
        Ok(SearchIndex {
            connection: self.current()?,
            table: format!("search_{prefix}"),
        })
    }
}

#[derive(laravel::db::FromRow)]
struct Hit {
    id: i64,
}

impl SearchIndex {
    pub async fn index(&self, id: i64, body: &str) -> laravel::Result<()> {
        if id <= 0 || body.is_empty() || body.len() > 8192 {
            return Err(ScopeError::Conflict.into());
        }
        self.connection
            .transaction(async |conn| {
                if conn.find::<Hit>(&self.table, id).await?.is_some() {
                    conn.update_text(&self.table, id, "body", body).await?;
                } else {
                    conn.insert(
                        &self.table,
                        [("id".into(), id.into()), ("body".into(), body.into())],
                    )
                    .await?;
                }
                Ok(())
            })
            .await
    }

    pub async fn remove(&self, id: i64) -> laravel::Result<bool> {
        Ok(self.connection.delete(&self.table, id).await? == 1)
    }

    /// One literal ASCII term. Never pass through caller-provided LIKE syntax.
    pub async fn search(&self, term: &str) -> laravel::Result<Vec<i64>> {
        if term.is_empty() || term.len() > 64 || !term.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err(ScopeError::Conflict.into());
        }
        self.connection
            .read(async {
                let rows = self
                    .connection
                    .read_table(&self.table)?
                    .filter(col("body").like(format!("%{term}%")))
                    .order_by("id")
                    .limit(100)
                    .get::<Hit>()
                    .await?;
                Ok(rows.into_iter().map(|row| row.id).collect())
            })
            .await
    }
}
