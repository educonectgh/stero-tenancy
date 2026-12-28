//! Register only in the trusted operator application.
use super::{
    DurableAuthority,
    execution::{FailurePolicy, Outcome, Selection},
};
use crate::{
    ScopeError, TenantId,
    persistent_registry::fleet::{Pool, Provisioner},
    run_central,
};
use laravel::{
    Result,
    console::{Console, clap},
    container::Inject,
};
use std::{
    collections::HashSet,
    pin::Pin,
    sync::{Arc, atomic::AtomicBool},
};

type Task<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

/// The application validates the complete argument vector and authorizes
/// the command before any dispatch. Return only non-sensitive exit codes.
pub trait Operator: Send + Sync + 'static {
    fn permit(&self, command: &str, args: &[String], tenant: Option<&TenantId>) -> bool;
    fn invoke(&self, command: String, args: Vec<String>) -> Task<u8>;
}

pub struct FleetConsole {
    refill: Option<Box<dyn Fn() -> Task<u32> + Send + Sync>>,
    link: Option<Box<dyn Fn(TenantId) -> Task<()> + Send + Sync>>,
    issuer: DurableAuthority,
    operator: Arc<dyn Operator>,
    pending: Option<Box<dyn Fn() -> Task<Vec<TenantId>> + Send + Sync>>,
}

impl FleetConsole {
    pub fn new(issuer: DurableAuthority, operator: Arc<dyn Operator>) -> Self {
        Self {
            issuer,
            operator,
            pending: None,
            refill: None,
            link: None,
        }
    }
    pub fn with_pool<P: Provisioner>(mut self, pool: Arc<Pool<P>>) -> Self {
        let refill = pool.clone();
        self.refill = Some(Box::new(move || {
            let pool = refill.clone();
            Box::pin(async move { pool.replenish().await })
        }));
        let link = pool.clone();
        self.link = Some(Box::new(move |id| {
            let pool = link.clone();
            Box::pin(async move { pool.set_link(&id, true).await })
        }));
        self.pending = Some(Box::new(move || {
            let pool = pool.clone();
            Box::pin(async move {
                Ok(pool
                    .pending(None, i64::MAX)
                    .await?
                    .into_iter()
                    .map(|row| row.id)
                    .collect())
            })
        }));
        self
    }
}

#[derive(clap::Parser)]
#[command(name = "tenancy:fleet")]
pub struct FleetCommand {
    command: String,
    #[arg(long)]
    central: bool,
    #[arg(long)]
    all: bool,
    #[arg(long)]
    tenant: Vec<String>,
    #[arg(long)]
    status: Option<String>,
    #[arg(last = true)]
    args: Vec<String>,
}

fn label(id: &TenantId) -> String {
    if id.as_str().parse::<TenantId>().as_ref() == Ok(id) {
        id.as_str().to_owned()
    } else {
        format!("key:{:02x?}", id.canonical_bytes())
    }
}

impl FleetCommand {
    async fn dispatch(&self, console: &mut Console, service: &FleetConsole) -> Result<u8> {
        let ids = self
            .tenant
            .iter()
            .map(|id| id.parse::<TenantId>().map_err(|_| ScopeError::Conflict))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if [self.central, self.all, !ids.is_empty()]
            .into_iter()
            .filter(|x| *x)
            .count()
            != 1
        {
            return Ok(2);
        }
        let op = &service.operator;
        if self.command == "refill" {
            if !self.central || self.status.is_some() || !self.args.is_empty() {
                return Ok(2);
            }
            if !op.permit("refill", &[], None) {
                return Ok(1);
            }
            let count = service.refill.as_ref().ok_or(ScopeError::Conflict)?().await?;
            console.line(format!("prepared {count}"));
            return Ok(0);
        }
        if matches!(self.command.as_str(), "down" | "up" | "link") {
            let [id] = ids.as_slice() else { return Ok(2) };
            if self.status.is_some() || !self.args.is_empty() {
                return Ok(2);
            }
            if !op.permit(&self.command, &[], Some(id)) {
                return Ok(1);
            }
            let registry = service.issuer.registry();
            let record = registry
                .get(id)
                .await?
                .filter(|r| r.is_active())
                .ok_or(ScopeError::Conflict)?;
            if self.command == "link" {
                service.link.as_ref().ok_or(ScopeError::Conflict)?(id.clone()).await?;
            } else {
                registry
                    .set_maintenance(record.revision(), self.command == "down")
                    .await?;
            }
            console.line(format!("{} {}", label(id), self.command));
            return Ok(0);
        }
        if self.command == "list" {
            if self.central || !self.args.is_empty() {
                return Ok(2);
            }
            let status = self.status.as_deref().unwrap_or("active");
            if !matches!(status, "active" | "retired" | "pending") {
                return Ok(2);
            }
            let options = [status.to_owned()];
            if !op.permit("list", &options, None) {
                return Ok(1);
            }
            let mut targets = if status == "pending" {
                service.pending.as_ref().ok_or(ScopeError::Conflict)?().await?
            } else {
                service
                    .issuer
                    .registry()
                    .list()
                    .await?
                    .into_iter()
                    .filter(|row| row.is_active() == (status == "active"))
                    .map(|row| row.tenant_id().clone())
                    .collect()
            };
            if !self.all {
                let wanted: HashSet<_> = ids.iter().collect();
                targets.retain(|id| wanted.contains(id));
                if wanted.len() != ids.len() || targets.len() != ids.len() {
                    return Ok(2);
                }
            }
            targets.sort_by_cached_key(TenantId::canonical_bytes);
            if targets
                .iter()
                .any(|id| !op.permit("list", &options, Some(id)))
            {
                return Ok(1);
            }
            for id in targets {
                console.line(format!("{} {status}", label(&id)))
            }
            return Ok(0);
        }
        if self.status.is_some() {
            return Ok(2);
        }
        let invoke = || op.invoke(self.command.clone(), self.args.clone());
        if self.central {
            if !op.permit(&self.command, &self.args, None) {
                return Ok(1);
            }
            let code = invoke().await?;
            console.line(format!("central {code}"));
            return Ok(code);
        }
        let selection = if self.all {
            Selection::AllActive
        } else {
            Selection::Only(ids)
        };
        let results = service
            .issuer
            .execute_selected(
                selection,
                FailurePolicy::Continue,
                &AtomicBool::new(false),
                |row| op.permit(&self.command, &self.args, Some(row.tenant_id())),
                |_| invoke(),
            )
            .await?;
        let mut failed = results.is_empty();
        for (id, outcome) in results {
            let code = match outcome {
                Outcome::Completed(code) => code,
                _ => 1,
            };
            console.line(format!("{} {code}", label(&id)));
            failed |= code != 0;
        }
        Ok(u8::from(failed))
    }
}

#[laravel::console::command]
impl FleetCommand {
    async fn handle(self, console: &mut Console, service: Inject<FleetConsole>) -> u8 {
        let Ok(grant) = service.issuer.authority.grant_central() else {
            return 1;
        };
        run_central(grant, self.dispatch(console, &service))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(1)
    }
}
