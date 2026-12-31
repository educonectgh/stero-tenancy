//! Per-handle, synchronous registry notifications. The application owns its
//! observer and must install it on each writer before sharing the handle.
#[cfg(feature = "sqlite")]
use super::SqliteRegistry;
use super::{TenantId, Transaction, native::NativeRegistry};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Before,
    Committed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TenantMutation {
    Created,
    MetadataChanged,
    Rotated,
    Retired,
}

/// No metadata, lease tokens or grants. Treat identities and names as private.
/// Revisions are proposed in Before and persisted in Committed.
#[derive(Clone, PartialEq, Eq)]
pub enum Mutation {
    Tenant {
        tenant: TenantId,
        revision: i64,
        kind: TenantMutation,
    },
    Domain {
        name: String,
        before: Option<DomainOwner>,
        after: Option<DomainOwner>,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub struct DomainOwner {
    pub tenant: TenantId,
    pub primary: bool,
}

pub(super) type Observer = Arc<dyn Fn(Stage, &Mutation) + Send + Sync>;

#[cfg(feature = "sqlite")]
impl SqliteRegistry {
    /// Register one trusted, nonblocking, non-panicking listener. A rollback
    /// discards the committed batch. No replay, cross-node delivery or retry.
    pub fn with_observer(
        mut self,
        observer: impl Fn(Stage, &Mutation) + Send + Sync + 'static,
    ) -> Self {
        self.observer = Some(Arc::new(observer));
        self
    }

    pub(super) async fn notify(
        &self,
        tx: &mut Transaction<'_>,
        events: Vec<Mutation>,
    ) -> laravel::Result<()> {
        notify(self.observer.as_ref(), tx, events).await
    }
}

impl NativeRegistry {
    /// Register a trusted, nonblocking, non-panicking per-handle listener.
    /// Like the legacy SQLite observer, this is not a durable event stream.
    pub fn with_observer(
        mut self,
        observer: impl Fn(Stage, &Mutation) + Send + Sync + 'static,
    ) -> Self {
        self.observer = Some(Arc::new(observer));
        self
    }
}

pub(super) async fn notify(
    observer: Option<&Observer>,
    tx: &mut Transaction<'_>,
    events: Vec<Mutation>,
) -> laravel::Result<()> {
    let Some(observer) = observer.cloned() else {
        return Ok(());
    };
    if events.is_empty() {
        return Ok(());
    }
    for event in &events {
        observer(Stage::Before, event);
    }
    tx.after_commit(move || async move {
        for event in &events {
            observer(Stage::Committed, event);
        }
        Ok(())
    })
    .await
}

// Compare both sides of a transfer together so ownership changes produce
// one update, not an apparent interval of unowned availability.
pub(super) fn diff(changes: &[(&TenantId, &[String], &[String])]) -> Vec<Mutation> {
    let mut names = BTreeMap::<String, (Option<DomainOwner>, Option<DomainOwner>)>::new();
    for &(tenant, before, after) in changes {
        for (is_new, list) in [(false, before), (true, after)] {
            for (i, name) in list.iter().enumerate() {
                let pair = names.entry(name.clone()).or_default();
                let slot = if is_new { &mut pair.1 } else { &mut pair.0 };
                *slot = Some(DomainOwner {
                    tenant: tenant.clone(),
                    primary: i == 0,
                });
            }
        }
    }
    names
        .into_iter()
        .filter(|(_, (a, b))| a != b)
        .map(|(name, (before, after))| Mutation::Domain {
            name,
            before,
            after,
        })
        .collect()
}
