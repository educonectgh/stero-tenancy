//! Offline SQLite fleet maintenance. A preview binds the catalog,
//! exact identities, manifest and operation through confirmation.
use super::*;
use crate::durable::execution::{FailurePolicy, Outcome};
use std::task::Poll;

async fn confirm_changes(
    revisions: &[&RegistryRevision],
    operation: Operation,
    receipts: &[Uuid],
    results: &[(TenantId, Outcome<Report>)],
) {
    for ((revision, id), (_, outcome)) in revisions.iter().zip(receipts).zip(results) {
        if let Outcome::Completed(report) = outcome {
            DatabaseChange::registered(revision, Some(*id), operation.into())
                .confirmed(report)
                .await;
        }
    }
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
pub struct ServerRun<'a> {
    pub targets: &'a [RegistryRevision],
    pub migrations: &'a [Migration],
    pub seeders: &'a [Seeder],
    pub operation: Operation,
    pub limit: usize,
    pub policy: FailurePolicy,
}
#[cfg(any(feature = "postgres", feature = "mysql"))]
impl ServerRun<'_> {
    pub(in crate::database) async fn execute(
        self,
        registry: &SqliteRegistry,
        confirm: impl FnOnce(&[Report]) -> bool,
        run: impl AsyncFn(&RegistryRevision, &Plan<'_>) -> laravel::Result<laravel::Result<Report>>,
    ) -> laravel::Result<Vec<(TenantId, Outcome<Report>)>> {
        registry.verifier().require_central()?;
        let attempt =
            registry
                .verifier()
                .attempt(crate::audit::Action::DatabaseMaintenance, None, None);
        let result = async {
            if self.targets.is_empty()
                || !(1..=32).contains(&self.limit)
                || self.operation == Operation::Seed
            {
                return Err(ScopeError::Conflict.into());
            }
            let mut targets = self.targets.to_vec();
            targets.sort_by_cached_key(|rev| rev.tenant_id().canonical_bytes());
            if targets
                .windows(2)
                .any(|w| w[0].tenant_id() == w[1].tenant_id())
            {
                return Err(ScopeError::Conflict.into());
            }
            let preview = Plan::new(self.migrations, self.seeders, self.operation, Mode::Preview)?;
            let _guard = registry.lock_stopped_workers()?;
            let reports = registry
                .transact(async |tx| {
                    // Reserve the registry writer before checking lifecycle state.
                    tx.query("UPDATE tenancy_registry_meta SET schema_version = schema_version WHERE singleton = 1")
                        .statement()
                        .await?;
                    let mut reports = Vec::new();
                    for rev in &targets {
                        registry.check_drained(tx, rev, true, None).await?;
                        reports.push(run(rev, &preview).await??);
                    }
                    if !confirm(&reports) {
                        return Err(ScopeError::Conflict.into());
                    }
                    Ok(reports)
                })
                .await?;
            let revisions: Vec<_> = targets.iter().collect();
            let (results, ids) = recorded_fleet(registry, &revisions, self.operation.into(), async |tx, receipts| {
                    let mut output = Vec::new();
                    let mut stopped = false;
                    for ((chunk, reports), receipts) in targets.chunks(self.limit)
                        .zip(reports.chunks(self.limit)).zip(receipts.chunks(self.limit)) {
                        if stopped {
                            for (rev, receipt) in chunk.iter().zip(receipts) {
                                settle_offline_receipt(tx, *receipt, None).await?;
                                output.push((rev.tenant_id().clone(), Outcome::Skipped));
                            }
                            continue;
                        }
                        let mut jobs: Vec<_> = chunk
                            .iter()
                            .zip(reports)
                            .zip(receipts)
                            .map(|((rev, report), receipt)| Some(Box::pin(async {
                                let mut apply = Plan::new(
                                    self.migrations, self.seeders, self.operation, Mode::ConfirmDestructive
                                )?;
                                apply.reviewed = Some(&report.changes);
                                if revisions.len() > 1 && let Err(error) = DatabaseChange::registered(
                                    rev, Some(*receipt), self.operation.into()
                                ).before().await {
                                    return Ok(Err(error));
                                }
                                run(rev, &apply).await
                            })))
                            .collect();
                        let mut results: Vec<_> = chunk.iter().map(|_| None).collect();
                        std::future::poll_fn(|cx| {
                            for (job, result) in jobs.iter_mut().zip(&mut results) {
                                if let Some(future) = job
                                    && let Poll::Ready(outcome) = future.as_mut().poll(cx)
                                {
                                    *job = None;
                                    *result = Some(outcome);
                                }
                            }
                            if jobs.iter().all(Option::is_none) {
                                Poll::Ready(())
                            } else {
                                Poll::Pending
                            }
                        })
                        .await;
                        for ((rev, result), receipt) in chunk.iter().zip(results).zip(receipts) {
                            let result = result.ok_or(ScopeError::Conflict)?;
                            record_transaction_result(tx, *receipt, &result).await?;
                            let outcome = match result {
                                Ok(Ok(report)) => Outcome::Completed(report),
                                _ => {
                                    stopped = matches!(self.policy, FailurePolicy::Stop);
                                    Outcome::Failed
                                }
                            };
                            output.push((rev.tenant_id().clone(), outcome));
                        }
                    }
                    Ok((output, receipts.to_vec()))
                })
                .await?;
            drop(_guard);
            confirm_changes(&revisions, self.operation, &ids, &results).await;
            Ok(results)
        }
        .await;
        attempt.finish(result)
    }
}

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
        let registry = catalog
            .fences
            .values()
            .next()
            .ok_or(ScopeError::Conflict)?
            .registry
            .legacy()?;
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
        let targets = registry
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
                    targets.push((fence, config));
                }
                Ok(targets)
            })
            .await;
        let result = async {
            let targets = targets?;
            let revisions: Vec<_> = targets.iter().map(|(fence, _)| &fence.revision).collect();
            let (results, ids) = recorded_fleet(
                registry,
                &revisions,
                self.operation.into(),
                async |tx, receipts| {
                    let mut output = Vec::new();
                    let mut stop = false;
                    for (wave, receipts) in targets.chunks(limit).zip(receipts.chunks(limit)) {
                        if stop {
                            for ((fence, _), receipt) in wave.iter().zip(receipts) {
                                settle_offline_receipt(tx, *receipt, None).await?;
                                output.push((fence.revision.tenant_id().clone(), Outcome::Skipped));
                            }
                            continue;
                        }
                        let mut tasks: Vec<_> = wave
                            .iter()
                            .zip(receipts)
                            .map(|((fence, config), receipt)| {
                                Some(Box::pin(async {
                                    let id = fence.revision.tenant_id();
                                    if revisions.len() > 1
                                        && let Err(error) = DatabaseChange::registered(
                                            &fence.revision,
                                            Some(*receipt),
                                            self.operation.into(),
                                        )
                                        .before()
                                        .await
                                    {
                                        return Ok(Err(error));
                                    }
                                    let connection = match catalog.manager.connect(config.clone()) {
                                        Ok(connection) => connection,
                                        Err(error) => return Ok(Err(error)),
                                    };
                                    observed_transaction(registry, &connection, async |tx| {
                                        plan.tenant_report(tx, id).await
                                    })
                                    .await
                                }))
                            })
                            .collect();
                        let mut results: Vec<_> = wave.iter().map(|_| None).collect();
                        std::future::poll_fn(|cx| {
                            for (slot, stored) in tasks.iter_mut().zip(&mut results) {
                                if let Some(task) = slot
                                    && let Poll::Ready(result) = task.as_mut().poll(cx)
                                {
                                    *slot = None;
                                    *stored = Some(result);
                                }
                            }
                            if tasks.iter().all(Option::is_none) {
                                Poll::Ready(())
                            } else {
                                Poll::Pending
                            }
                        })
                        .await;
                        for (((fence, _), result), receipt) in
                            wave.iter().zip(results).zip(receipts)
                        {
                            let result = result.ok_or(ScopeError::Conflict)?;
                            record_transaction_result(tx, *receipt, &result).await?;
                            let outcome = match result {
                                Ok(Ok(report)) => Outcome::Completed(report),
                                _ => {
                                    stop = matches!(policy, FailurePolicy::Stop);
                                    Outcome::Failed
                                }
                            };
                            output.push((fence.revision.tenant_id().clone(), outcome));
                        }
                    }
                    Ok((output, receipts.to_vec()))
                },
            )
            .await?;
            drop(_guard);
            confirm_changes(&revisions, self.operation, &ids, &results).await;
            Ok(results)
        }
        .await;
        attempt.finish(result)
    }
}
