//! Native Laravel model data bound to a checked catalog entry.

use super::*;
use laravel::model::{Column, Model};
use std::num::NonZeroU32;

/// A model snapshot with the catalog binding used for its subsequent queries.
/// Laravel's native model stores a connection name. The checked wrapper keeps
/// the actual catalog entry and exposes typed data and guarded persistence.
pub struct LoadedModel<M: Model> {
    connection: TenantConnection,
    record: M,
}

impl TenantConnection {
    /// Load a Laravel model by its declared key on this owned connection.
    pub async fn load_model<M: Model>(
        &self,
        key: M::Key,
    ) -> laravel::Result<Option<LoadedModel<M>>> {
        let query = self
            .model_table::<M>(true)?
            .filter(col(M::META.key.name()).eq(key));
        let record = self.read(query.first::<M>()).await?;
        Ok(record.map(|record| LoadedModel {
            connection: self.clone(),
            record,
        }))
    }

    fn model_table<M: Model>(&self, read: bool) -> laravel::Result<laravel::db::Builder> {
        if M::META.connection.is_some() {
            return Err(ScopeError::Conflict.into());
        }
        validate_column(M::META.key.name())?;
        if read {
            self.read_table(M::META.table)
        } else {
            self.table(M::META.table)
        }
    }
}

impl<M: Model> LoadedModel<M> {
    /// Access data already read by this execution. A field value is a snapshot.
    pub fn column<T>(&self, column: Column<M, T>) -> &T {
        column.get(&self.record)
    }

    /// Update one declared text field using the original binding and key.
    pub async fn update_text(
        &mut self,
        column: Column<M, String>,
        value: &str,
    ) -> laravel::Result<u64> {
        validate_column(column.name())?;
        if column.name() == M::META.key.name() {
            return Err(ScopeError::Conflict.into());
        }
        let query = self
            .connection
            .model_table::<M>(false)?
            .filter(col(M::META.key.name()).eq(M::META.key.get(&self.record).clone()));
        let count = self
            .connection
            .transaction(async |connection| {
                let affected = query
                    .update(Values::new().set(column.name(), value))
                    .await?;
                connection.direct_affected_count(affected).await
            })
            .await?;
        if count == 1 {
            *column.__get_mut(&mut self.record) = value.to_owned();
        }
        Ok(count)
    }

    /// Read a bounded collection of children by their declared foreign key on
    /// the same owned connection. Keys must match the parent model's key type.
    pub async fn children<N: Model>(
        &self,
        foreign_key: Column<N, M::Key>,
        limit: NonZeroU32,
    ) -> laravel::Result<Vec<LoadedModel<N>>> {
        validate_column(foreign_key.name())?;
        let query = self
            .connection
            .model_table::<N>(true)?
            .filter(col(foreign_key.name()).eq(M::META.key.get(&self.record).clone()))
            .order_by(N::META.key.name())
            .limit(u64::from(limit.get()));
        let records = self.connection.read(query.get::<N>()).await?;
        Ok(records
            .into_iter()
            .map(|record| LoadedModel {
                connection: self.connection.clone(),
                record,
            })
            .collect())
    }

    /// Delete this row by its original key on its original connection.
    pub async fn delete(self) -> laravel::Result<u64> {
        let query = self
            .connection
            .model_table::<M>(false)?
            .filter(col(M::META.key.name()).eq(M::META.key.get(&self.record).clone()));
        self.connection
            .transaction(async |connection| {
                let affected = query.delete().await?;
                connection.direct_affected_count(affected).await
            })
            .await
    }
}
