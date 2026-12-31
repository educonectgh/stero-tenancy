//! Bounded, process-local diagnostics for admitted requests and queue attempts.
use super::{Outcome, RegistryHandle, clock, scoped};
#[cfg(feature = "sqlite")]
use crate::persistent_registry::SqliteRegistry;
use crate::{ScopeError, TenantId};
use laravel::queue::JobId;
use serde::Serialize;
#[cfg(feature = "sqlite")]
use std::sync::Arc;
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
};

const EVENTS_PER_SCOPE: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum AttemptState {
    Started,
    HandlerSucceeded,
    HandlerFailed,
}

/// The complete public schema. No request or job content reaches the buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum EventKind {
    Trace {
        outcome: Outcome,
        elapsed_ms: u64,
    },
    Job {
        id: JobId,
        attempt: u32,
        state: AttemptState,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Event {
    pub at_ms: u64,
    pub kind: EventKind,
}

#[derive(Default)]
struct Events {
    central: VecDeque<Event>,
    tenants: HashMap<TenantId, (i64, VecDeque<Event>)>,
}

pub struct Monitor {
    registry: RegistryHandle,
    events: Mutex<Events>,
}

impl Monitor {
    /// Create one monitor for a trusted application and its matching registry.
    #[cfg(feature = "sqlite")]
    pub fn new(registry: Arc<SqliteRegistry>) -> laravel::Result<Self> {
        Self::bound_new(RegistryHandle::Legacy(registry))
    }
    pub(crate) fn bound_new(registry: RegistryHandle) -> laravel::Result<Self> {
        registry.verifier()?.require_central()?;
        Ok(Self {
            registry,
            events: Mutex::default(),
        })
    }

    pub(crate) fn check_registry(&self, registry: &RegistryHandle) -> laravel::Result<()> {
        if !self.registry.same(registry) {
            return Err(ScopeError::Conflict.into());
        }
        Ok(())
    }

    /// Read only the current durable tenant revision. No target selector.
    pub async fn tenant_events(&self) -> laravel::Result<Vec<Event>> {
        scoped(&self.registry, async |revision| {
            self.read_tenant(revision.tenant_id(), revision.number())
        })
        .await
    }

    /// Read an explicitly selected active tenant as a trusted central operator.
    pub async fn tenant_events_central(&self, id: &TenantId) -> laravel::Result<Vec<Event>> {
        self.registry.verifier()?.require_central()?;
        let row = self
            .registry
            .get(id)
            .await?
            .filter(|row| row.is_active())
            .ok_or(ScopeError::Stale)?;
        self.registry.verifier()?.require_central()?;
        self.read_tenant(id, row.revision().number())
    }

    pub fn central_events(&self) -> laravel::Result<Vec<Event>> {
        self.registry.verifier()?.require_central()?;
        let events = self.events.lock().map_err(|_| ScopeError::Unavailable)?;
        Ok(events.central.iter().copied().collect())
    }

    fn read_tenant(&self, id: &TenantId, revision: i64) -> laravel::Result<Vec<Event>> {
        let events = self.events.lock().map_err(|_| ScopeError::Unavailable)?;
        Ok(events
            .tenants
            .get(id)
            .filter(|(owner, _)| *owner == revision)
            .map_or_else(Vec::new, |(_, events)| events.iter().copied().collect()))
    }

    pub(crate) async fn record_tenant(&self, kind: EventKind) -> laravel::Result<()> {
        scoped(&self.registry, async |revision| {
            let event = Event {
                at_ms: clock()?,
                kind,
            };
            let mut events = self.events.lock().map_err(|_| ScopeError::Unavailable)?;
            let (owner, timeline) = events
                .tenants
                .entry(revision.tenant_id().clone())
                .or_insert_with(|| (revision.number(), VecDeque::new()));
            if *owner > revision.number() {
                return Err(ScopeError::Stale.into());
            }
            if *owner < revision.number() {
                *owner = revision.number();
                timeline.clear();
            }
            append(timeline, event);
            Ok(())
        })
        .await
    }

    pub(crate) fn record_central(&self, kind: EventKind) -> laravel::Result<()> {
        self.registry.verifier()?.require_central()?;
        let event = Event {
            at_ms: clock()?,
            kind,
        };
        let mut events = self.events.lock().map_err(|_| ScopeError::Unavailable)?;
        append(&mut events.central, event);
        Ok(())
    }
}

fn append(events: &mut VecDeque<Event>, event: Event) {
    if events.len() == EVENTS_PER_SCOPE {
        events.pop_front();
    }
    events.push_back(event);
}
