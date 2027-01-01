//! Per-handle, synchronous registry notifications. The application owns its
//! observer and must install it on each writer before sharing the handle.
#[cfg(feature = "sqlite")]
use super::SqliteRegistry;
use super::{DomainOwner, RegistryError, TenantId, Transaction, native::NativeRegistry};
use crate::events::{
    CreatingDomain, CreatingTenant, DeletingDomain, DeletingTenant, DomainCreated, DomainDeleted,
    DomainSaved, DomainUpdated, RetiringTenant, RotatingTenant, SavingDomain, SavingTenant,
    TenantCreated, TenantDeleted, TenantRetired, TenantRotated, TenantSaved, TenantUpdated,
    UpdatingDomain, UpdatingTenant,
};
use laravel::{context::Context, event};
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

pub(super) type Observer = Arc<dyn Fn(Stage, &Mutation) + Send + Sync>;

pub(super) async fn creating(tenant: &TenantId) -> laravel::Result<()> {
    if Context::current().is_none() {
        return Ok(());
    }
    async {
        SavingTenant {
            tenant: tenant.clone(),
            revision: 1,
        }
        .dispatch()
        .await?;
        CreatingTenant {
            tenant: tenant.clone(),
            revision: 1,
        }
        .dispatch()
        .await
    }
    .await
    .map_err(|error| {
        // Only a collision confirmed by the registry may trigger generation retries.
        if error.downcast_ref::<RegistryError>() == Some(&RegistryError::DuplicateIdentity) {
            let cause: Box<dyn std::error::Error + Send + Sync> = error.into();
            std::io::Error::other(cause).into()
        } else {
            error
        }
    })
}

pub(super) async fn created(tenant: TenantId) {
    dispatch_committed(TenantCreated {
        tenant: tenant.clone(),
        revision: 1,
    })
    .await;
    dispatch_committed(TenantSaved {
        tenant,
        revision: 1,
    })
    .await;
}

impl TenantMutation {
    pub(super) async fn dispatch_before(
        self,
        tenant: &TenantId,
        revision: i64,
    ) -> laravel::Result<()> {
        if Context::current().is_none() {
            return Ok(());
        }
        let tenant = tenant.clone();
        match self {
            Self::Created => creating(&tenant).await,
            Self::MetadataChanged => {
                SavingTenant {
                    tenant: tenant.clone(),
                    revision,
                }
                .dispatch()
                .await?;
                UpdatingTenant { tenant, revision }.dispatch().await
            }
            Self::Rotated => RotatingTenant { tenant, revision }.dispatch().await,
            Self::Retired => {
                RetiringTenant {
                    tenant: tenant.clone(),
                    revision,
                }
                .dispatch()
                .await?;
                DeletingTenant { tenant, revision }.dispatch().await
            }
        }
    }

    pub(super) async fn dispatch_after(self, tenant: TenantId, revision: i64) {
        match self {
            Self::Created => created(tenant).await,
            Self::MetadataChanged => {
                dispatch_committed(TenantUpdated {
                    tenant: tenant.clone(),
                    revision,
                })
                .await;
                dispatch_committed(TenantSaved { tenant, revision }).await;
            }
            Self::Rotated => dispatch_committed(TenantRotated { tenant, revision }).await,
            Self::Retired => {
                dispatch_committed(TenantRetired {
                    tenant: tenant.clone(),
                    revision,
                })
                .await;
                dispatch_committed(TenantDeleted { tenant, revision }).await;
            }
        }
    }
}

pub(crate) async fn proposal(event: impl Send + Sync + 'static) -> laravel::Result<()> {
    if Context::current().is_some() {
        event::dispatch(event).await?;
    }
    Ok(())
}

pub(crate) async fn dispatch_committed(event: impl Send + Sync + 'static) {
    if Context::current().is_none() {
        return;
    }
    // Keep listener errors and panics from turning a successful commit into a write error.
    let result = laravel::task::spawn(event::dispatch(event)).await;
    if let Err(error) = result
        .map_err(laravel::Error::from)
        .and_then(|result| result)
    {
        laravel::report(error);
    }
}

pub(super) async fn prepare(
    observer: Option<&Observer>,
    tx: &mut Transaction<'_>,
    events: &[Mutation],
) -> laravel::Result<()> {
    dispatch_before(events).await?;
    if observer.is_some() {
        notify(observer, tx, events.to_vec()).await?;
    }
    Ok(())
}

pub(super) async fn dispatch_before(events: &[Mutation]) -> laravel::Result<()> {
    if Context::current().is_some() {
        for event in events {
            match event.clone() {
                Mutation::Tenant {
                    tenant,
                    revision,
                    kind,
                } => {
                    kind.dispatch_before(&tenant, revision).await?;
                }
                Mutation::Domain {
                    name,
                    before,
                    after,
                } => {
                    if after.is_some() {
                        SavingDomain {
                            name: name.clone(),
                            before: before.clone(),
                            after: after.clone(),
                        }
                        .dispatch()
                        .await?;
                    }
                    match (&before, &after) {
                        (None, Some(_)) => {
                            CreatingDomain {
                                name,
                                before,
                                after,
                            }
                            .dispatch()
                            .await?
                        }
                        (Some(_), Some(_)) => {
                            UpdatingDomain {
                                name,
                                before,
                                after,
                            }
                            .dispatch()
                            .await?
                        }
                        (Some(_), None) => {
                            DeletingDomain {
                                name,
                                before,
                                after,
                            }
                            .dispatch()
                            .await?
                        }
                        (None, None) => {}
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) async fn dispatch_after(events: Vec<Mutation>) {
    for event in events {
        match event {
            Mutation::Tenant {
                tenant,
                revision,
                kind,
            } => {
                kind.dispatch_after(tenant, revision).await;
            }
            Mutation::Domain {
                name,
                before,
                after,
            } => {
                match (&before, &after) {
                    (None, Some(_)) => {
                        dispatch_committed(DomainCreated {
                            name: name.clone(),
                            before: before.clone(),
                            after: after.clone(),
                        })
                        .await;
                    }
                    (Some(_), Some(_)) => {
                        dispatch_committed(DomainUpdated {
                            name: name.clone(),
                            before: before.clone(),
                            after: after.clone(),
                        })
                        .await;
                    }
                    (Some(_), None) => {
                        dispatch_committed(DomainDeleted {
                            name,
                            before,
                            after,
                        })
                        .await;
                        continue;
                    }
                    (None, None) => continue,
                }
                dispatch_committed(DomainSaved {
                    name,
                    before,
                    after,
                })
                .await;
            }
        }
    }
}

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

    pub(super) async fn prepare_mutations(
        &self,
        tx: &mut Transaction<'_>,
        events: Vec<Mutation>,
    ) -> laravel::Result<()> {
        prepare(self.observer.as_ref(), tx, &events).await?;
        after_commit(tx, events).await
    }
}

#[cfg(feature = "sqlite")]
pub(super) async fn after_commit(
    tx: &mut Transaction<'_>,
    events: Vec<Mutation>,
) -> laravel::Result<()> {
    if !events.is_empty() && Context::current().is_some() {
        tx.after_commit(move || async move {
            dispatch_after(events).await;
            Ok(())
        })
        .await?;
    }
    Ok(())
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
