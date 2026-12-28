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
/// the command before any dispatch. Return only operator-safe output.
pub trait Operator: Send + Sync + 'static {
    fn permit(&self, command: &str, args: &[String], tenant: Option<&TenantId>) -> bool;
    fn invoke(&self, command: String, args: Vec<String>) -> Task<CommandOutput>;
}

pub struct CommandOutput {
    pub code: u8,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    fn report(&self, console: &mut Console, target: &str) {
        for line in self.stdout.lines() {
            console.line(format!("{target}: {line}"));
        }
        for line in self.stderr.lines() {
            console.error(format!("{target}: {line}"));
        }
        console.line(format!("{target} {}", self.code));
    }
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
    if !id.as_str().starts_with("key:") && id.as_str().parse::<TenantId>().as_ref() == Ok(id) {
        id.as_str().to_owned()
    } else {
        format!("key:{}", crate::resources::hex(&id.canonical_bytes()))
    }
}

fn parse_target(value: &str) -> Result<TenantId> {
    let Some(encoded) = value.strip_prefix("key:") else {
        return Ok(value.parse().map_err(|_| ScopeError::Conflict)?);
    };
    if encoded.len() > 2048 || encoded.len() % 2 != 0 || !encoded.is_ascii() {
        return Err(ScopeError::Conflict.into());
    }
    let bytes = (0..encoded.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&encoded[index..index + 2], 16))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| ScopeError::Conflict)?;
    let target = TenantId::from_canonical_bytes(&bytes).map_err(|_| ScopeError::Conflict)?;
    if crate::resources::hex(&target.canonical_bytes()) != encoded {
        return Err(ScopeError::Conflict.into());
    }
    Ok(target)
}

impl FleetCommand {
    async fn dispatch(&self, console: &mut Console, service: &FleetConsole) -> Result<u8> {
        let ids = self
            .tenant
            .iter()
            .map(|id| parse_target(id))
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
            let result = invoke().await?;
            result.report(console, "central");
            return Ok(result.code);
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
            match outcome {
                Outcome::Completed(result) => {
                    result.report(console, &label(&id));
                    failed |= result.code != 0;
                }
                _ => {
                    console.line(format!("{} 1", label(&id)));
                    failed = true;
                }
            }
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
