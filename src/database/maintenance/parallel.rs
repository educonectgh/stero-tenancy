//! Offline SQLite fleet maintenance. A preview binds the catalog,
//! exact identities, manifest and operation through confirmation.
use super::*;
use crate::durable::execution::{FailurePolicy, Outcome};
use std::task::Poll;

pub struct Preview<'a> {
    catalog: &'a TenantDatabases,
    operation: Operation,
    migrations: &'a [Migration],
    reports: Vec<Report>,
}

impl TenantDatabases {
    pub async fn preview_fleet<'a>(
        &'a self,
        ids: &[TenantId],
        migrations: &'a [Migration],
        operation: Operation,
    ) -> laravel::Result<Preview<'a>> {
        if operation == Operation::Seed {
            return Err(ScopeError::Conflict.into());
        }
        let reports = self
            .maintain_sqlite(
                Selection::Selected(ids),
                migrations,
                &[],
                operation,
                Mode::Preview,
            )
            .await?;
        Ok(Preview {
            catalog: self,
            operation,
            migrations,
            reports,
        })
    }
}

impl Preview<'_> {
    pub fn targets(&self) -> &[Report] {
        &self.reports
    }

    /// Stop applies between waves. Resume only failed or skipped targets
    /// after reconciling the ledger and obtaining a new preview.
    pub async fn confirm(
        self,
        limit: usize,
        policy: FailurePolicy,
        allow: impl Fn(Operation, &Report) -> bool,
    ) -> laravel::Result<Vec<(TenantId, Outcome<Report>)>> {
        if !(1..=32).contains(&limit) || self.reports.iter().any(|r| !allow(self.operation, r)) {
            return Err(ScopeError::Conflict.into());
        }
        let catalog = self.catalog;
        let registry = &catalog
            .fences
            .values()
            .next()
            .ok_or(ScopeError::Conflict)?
            .registry;
        registry.verifier().require_central()?;
        let attempt =
            registry
                .verifier()
                .attempt(crate::audit::Action::DatabaseMaintenance, None, None);
        let plan = Plan::new(
            self.migrations,
            &[],
            self.operation,
            Mode::ConfirmDestructive,
        )?;
        let preview = Plan::new(self.migrations, &[], self.operation, Mode::Preview)?;
        let _guard = registry.lock_stopped_workers()?;
        let result = registry
            .transact(async |tx| {
                let mut targets = Vec::new();
                for report in &self.reports {
                    let (fence, config) = catalog.sqlite_maintenance_target(&report.tenant)?;
                    registry
                        .check_drained(tx, &fence.revision, true, None)
                        .await?;
                    let connection = catalog.manager.connect(config.clone())?;
                    let current = preview.execute(registry, &report.tenant, &connection).await;
                    connection.close().await;
                    if current?.changes != report.changes {
                        return Err(ScopeError::Conflict.into());
                    }
                    targets.push((&report.tenant, config));
                }
                let mut output = Vec::new();
                let mut stop = false;
                for wave in targets.chunks(limit) {
                    if stop {
                        output.extend(wave.iter().map(|(id, _)| ((*id).clone(), Outcome::Skipped)));
                        continue;
                    }
                    let mut tasks: Vec<_> = wave
                        .iter()
                        .map(|(id, config)| {
                            Some(Box::pin(async {
                                let connection = catalog.manager.connect(config.clone())?;
                                let result = plan.execute(registry, id, &connection).await;
                                connection.close().await;
                                result
                            }))
                        })
                        .collect();
                    let mut statuses: Vec<_> = wave.iter().map(|_| Outcome::Failed).collect();
                    std::future::poll_fn(|cx| {
                        for (slot, status) in tasks.iter_mut().zip(&mut statuses) {
                            if let Some(task) = slot
                                && let Poll::Ready(result) = task.as_mut().poll(cx)
                            {
                                *slot = None;
                                match result {
                                    Ok(report) => *status = Outcome::Completed(report),
                                    Err(_) => stop = matches!(policy, FailurePolicy::Stop),
                                }
                            }
                        }
                        if tasks.iter().all(Option::is_none) {
                            Poll::Ready(())
                        } else {
                            Poll::Pending
                        }
                    })
                    .await;
                    output.extend(wave.iter().map(|(id, _)| (*id).clone()).zip(statuses));
                }
                Ok(output)
            })
            .await;
        attempt.finish(result)
    }
}
