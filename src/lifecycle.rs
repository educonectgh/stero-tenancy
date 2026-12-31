//! Ordered, execution-local activation. Reversion must also work during Drop.
use crate::{
    AuthorityVerifier, ScopeError, TenantGrant, TenantId, TenantSnapshot, current_tenant,
    events::{BootstrappingTenancy, TenancyBootstrapped},
    scope::{end_tenant_notifications, notify_tenant, run_tenant_execution},
};
use laravel::context::Context;
use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
};

pub type Start<'a> = Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>>;

/// Prepared without side effects. Reversion must compensate even a partially
/// polled start, without depending on ambient authority. Never block in revert.
pub trait Activation: Send {
    fn start(&mut self) -> Start<'_>;
    fn revert(self: Box<Self>) -> laravel::Result<()>;
}

pub trait Bootstrapper: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    fn requires(&self) -> &'static [&'static str] {
        &[]
    }
    fn selected(&self, _: &TenantId) -> bool {
        true
    }
    fn prepare(&self, tenant: &TenantId) -> laravel::Result<Box<dyn Activation>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Initializing,
    Starting(&'static str),
    Started(&'static str),
    Ready,
    Failed,
    Cancelled,
    Ending,
    Reverting(&'static str),
    Reverted(&'static str),
    Quarantined(&'static str),
    Ended,
}
type Listener = dyn Fn(&TenantId, Event) -> laravel::Result<()> + Send + Sync;
struct Step {
    name: &'static str,
    dependencies: &'static [&'static str],
    extension: Box<dyn Bootstrapper>,
    quarantined: AtomicBool,
}
pub struct Pipeline {
    verifier: AuthorityVerifier,
    steps: Vec<Step>,
    notify: Box<Listener>,
}

impl Pipeline {
    pub(crate) fn belongs_to(&self, verifier: &AuthorityVerifier) -> bool {
        self.verifier.same(verifier)
    }
    pub fn new(
        verifier: AuthorityVerifier,
        extensions: Vec<Box<dyn Bootstrapper>>,
    ) -> laravel::Result<Self> {
        let mut steps = Vec::<Step>::new();
        for extension in extensions {
            let name = extension.name();
            let dependencies = extension.requires();
            if name.trim().is_empty()
                || steps.iter().any(|s| s.name == name)
                || dependencies
                    .iter()
                    .any(|dep| !steps.iter().any(|s| s.name == *dep))
            {
                return Err(ScopeError::Conflict.into());
            }
            steps.push(Step {
                name,
                dependencies,
                extension,
                quarantined: AtomicBool::new(false),
            });
        }
        Ok(Self {
            verifier,
            steps,
            notify: Box::new(|_, _| Ok(())),
        })
    }

    pub fn listen(
        mut self,
        listener: impl Fn(&TenantId, Event) -> laravel::Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.notify = Box::new(listener);
        self
    }

    pub fn quarantined(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.steps
            .iter()
            .filter(|s| s.quarantined.load(Ordering::Acquire))
            .map(|s| s.name)
    }

    pub async fn run<T>(
        &self,
        grant: TenantGrant,
        handler: impl Future<Output = laravel::Result<T>>,
    ) -> laravel::Result<T> {
        run_tenant_execution(grant, async {
            self.current_owner()?;
            notify_tenant(self.run_current(handler)).await??
        })
        .await?
    }

    fn current_owner(&self) -> Result<TenantSnapshot, ScopeError> {
        let owner = self.verifier.snapshot_tenant(&current_tenant()?)?;
        owner.require_current()?;
        Ok(owner)
    }

    pub(crate) async fn run_current<T, E>(
        &self,
        handler: impl Future<Output = Result<T, E>>,
    ) -> laravel::Result<Result<T, E>> {
        let id = current_tenant()?;
        let owner = self.current_owner()?;
        let mut run = Session {
            pipeline: self,
            id,
            stack: Vec::new(),
            closed: false,
        };
        let result = async {
            run.emit(Event::Initializing)?;
            if Context::current().is_some() {
                owner.require_current()?;
                BootstrappingTenancy {
                    tenant: run.id.clone(),
                }
                .dispatch()
                .await?;
                owner.require_current()?;
            }
            let mut selected = Vec::new();
            for step in &self.steps {
                if !step.extension.selected(&run.id) {
                    continue;
                }
                if step.dependencies.iter().any(|dep| !selected.contains(dep)) {
                    return Err(ScopeError::Conflict.into());
                }
                selected.push(step.name);
            }
            for step in &self.steps {
                if !selected.contains(&step.name) {
                    continue;
                }
                if step.quarantined.load(Ordering::Acquire) {
                    return Err(ScopeError::Unavailable.into());
                }
                run.emit(Event::Starting(step.name))?;
                owner.require_current()?;
                let activation = step.extension.prepare(&run.id)?;
                run.stack.push((step, activation));
                run.stack.last_mut().expect("just pushed").1.start().await?;
                owner.require_current()?;
                run.emit(Event::Started(step.name))?;
            }
            run.emit(Event::Ready)?;
            owner.require_current()?;
            if Context::current().is_some() {
                TenancyBootstrapped {
                    tenant: run.id.clone(),
                }
                .dispatch()
                .await?;
                owner.require_current()?;
            }
            let value = handler.await;
            owner.require_current()?;
            Ok::<_, laravel::Error>(value)
        }
        .await;
        let failed = !matches!(&result, Ok(Ok(_)));
        end_tenant_notifications().await;
        run.close(failed.then_some(Event::Failed))?;
        owner.require_current()?;
        result
    }
}

struct Session<'a> {
    pipeline: &'a Pipeline,
    id: TenantId,
    stack: Vec<(&'a Step, Box<dyn Activation>)>,
    closed: bool,
}
impl Session<'_> {
    fn emit(&self, event: Event) -> laravel::Result<()> {
        catch_unwind(AssertUnwindSafe(|| (self.pipeline.notify)(&self.id, event)))
            .map_err(|_| ScopeError::Unavailable)?
    }
    fn close(&mut self, reason: Option<Event>) -> laravel::Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let mut failed = reason.is_some_and(|event| self.emit(event).is_err());
        failed |= self.emit(Event::Ending).is_err();
        while let Some((step, activation)) = self.stack.pop() {
            failed |= self.emit(Event::Reverting(step.name)).is_err();
            let event = if matches!(
                catch_unwind(AssertUnwindSafe(|| activation.revert())),
                Ok(Ok(()))
            ) {
                Event::Reverted(step.name)
            } else {
                step.quarantined.store(true, Ordering::Release);
                failed = true;
                Event::Quarantined(step.name)
            };
            failed |= self.emit(event).is_err();
        }
        failed |= self.emit(Event::Ended).is_err();
        if failed {
            return Err(ScopeError::Unavailable.into());
        }
        Ok(())
    }
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        let reason = if std::thread::panicking() {
            Event::Failed
        } else {
            Event::Cancelled
        };
        let _ = self.close(Some(reason));
    }
}
