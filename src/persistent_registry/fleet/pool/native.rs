use super::*;
use crate::database::maintenance::{Mode, Operation, Plan, Report, TenantMigrations};
use crate::{
    audit::Action,
    durable::NativeAdmission,
    persistent_registry::{
        Recorded,
        native::{NativePending, NativePendingState as Stage, NativeRegistry},
    },
    scope::within_central,
};
use laravel::str::Uuid;

pub trait NativeMaintenance: Provisioner {
    fn execute_plan(
        &self,
        verifier: &crate::AuthorityVerifier,
        id: &TenantId,
        plan: &Plan<'_>,
    ) -> impl Future<Output = Result<Report>> + Send;
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
impl NativeMaintenance for crate::database::NativeServer {
    async fn execute_plan(
        &self,
        _: &crate::AuthorityVerifier,
        id: &TenantId,
        plan: &Plan<'_>,
    ) -> Result<Report> {
        self.maintain(id, plan).await
    }
}

/// A V5 allocation pool. The host supplies stable identities and request IDs.
/// Every external effect follows a committed, exclusive allocation transition.
pub struct NativePool<'a, P> {
    pub(super) admission: &'a NativeAdmission,
    pub(super) backend: P,
    binding: [u8; 32],
}

impl<'a, P: Provisioner> NativePool<'a, P> {
    pub fn open(admission: &'a NativeAdmission, backend: P) -> Result<Self> {
        let registry = admission.registry();
        registry.admission_verifier()?.require_central()?;
        let binding = backend.native_binding(registry)?;
        if binding.is_empty() {
            return Err(invalid());
        }
        Ok(Self {
            admission,
            backend,
            binding: Sha256::digest(binding).into(),
        })
    }

    fn registry(&self) -> &NativeRegistry {
        self.admission.registry()
    }

    fn check(&self, row: &NativePending) -> Result<()> {
        if !row.matches_binding(&self.binding) {
            return Err(stale());
        }
        Ok(())
    }

    /// Replenish one slot. A repeated request never runs seed twice.
    pub async fn replenish(&self, id: &TenantId, request: Uuid) -> Result<NativePending> {
        let registry = self.registry();
        let defaults = TenantMetadata::default();
        let row = registry
            .reserve_pending(id, request, self.binding, &defaults)
            .await?;
        if row.state() == Stage::Ready {
            return Ok(row);
        }
        let attempt =
            registry
                .admission_verifier()?
                .attempt(Action::DatabaseProvision, Some(id), None);
        attempt.finish(
            async {
                let pending = registry
                    .advance_pending(&row, Stage::Preparing, None)
                    .await?;
                let result = within_central(
                    registry.admission_verifier()?,
                    self.backend.prepare(id, &defaults),
                )
                .await?;
                self.settle(&pending, result, Stage::Ready).await
            }
            .await,
        )
    }

    pub async fn ready(&self) -> Result<Vec<NativePending>> {
        Ok(self
            .registry()
            .pending_tenants()
            .await?
            .into_iter()
            .filter(|row| row.state() == Stage::Ready && row.matches_binding(&self.binding))
            .collect())
    }

    /// Claim this exact slot once. A stale claimant cannot change the profile.
    pub async fn claim(
        &self,
        ready: &NativePending,
        profile: &TenantMetadata,
    ) -> Result<RegistryRecord> {
        self.claim_with(ready, profile, async { Ok(None) }).await
    }

    async fn claim_with(
        &self,
        ready: &NativePending,
        profile: &TenantMetadata,
        initialize: impl Future<Output = Result<Option<Report>>>,
    ) -> Result<RegistryRecord> {
        self.check(ready)?;
        let id = ready.tenant_id();
        let registry = self.registry();
        let attempt = registry
            .admission_verifier()?
            .attempt(Action::Create, Some(id), None);
        attempt.finish(
            async {
                let pending = registry
                    .advance_pending(ready, Stage::Personalizing, Some(profile))
                    .await?;
                let result = within_central(registry.admission_verifier()?, async {
                    self.backend.personalize(id, profile).await?;
                    initialize.await
                })
                .await?;
                let (result, report) = match result {
                    Ok(report) => (Ok(()), report),
                    Err(error) => (Err(error), None),
                };
                self.settle(&pending, result, Stage::Published).await?;
                if let Some(report) = report {
                    DatabaseChange::allocation(id, ready.revision(), DatabaseOperation::Migrate)
                        .confirmed(&report)
                        .await;
                }
                registry
                    .get(id)
                    .await?
                    .filter(RegistryRecord::is_active)
                    .ok_or_else(stale)
            }
            .await,
        )
    }

    async fn settle(
        &self,
        pending: &NativePending,
        result: Result<()>,
        success: Stage,
    ) -> Result<NativePending> {
        let stage = if result.is_ok() {
            success
        } else {
            Stage::Failed
        };
        let row = self
            .registry()
            .advance_pending(pending, stage, None)
            .await?;
        result?;
        Ok(row)
    }

    /// Remove only an idle slot or a returned failure. Interrupted effects
    /// remain quarantined because their workers might still be running.
    pub async fn prune(&self, row: &NativePending) -> Result<()> {
        self.check(row)?;
        let registry = self.registry();
        let id = row.tenant_id();
        let attempt =
            registry
                .admission_verifier()?
                .attempt(Action::DatabaseDelete, Some(id), None);
        attempt.finish(
            async {
                let cleaning = registry.advance_pending(row, Stage::Cleaning, None).await?;
                let outcome = within_central(
                    registry.admission_verifier()?,
                    destroy_database(&self.backend, id),
                )
                .await??;
                registry
                    .advance_pending(&cleaning, Stage::Cleaned, None)
                    .await?;
                DatabaseChange::allocation(id, cleaning.revision(), DatabaseOperation::Delete)
                    .confirmed(&outcome)
                    .await;
                Ok(())
            }
            .await,
        )
    }

    pub(crate) async fn published(&self, id: &TenantId) -> Result<()> {
        let row = self.registry().allocation(id).await?;
        self.check(&row)?;
        if row.state() != Stage::Published {
            return Err(stale());
        }
        Ok(())
    }

    pub(super) async fn migrate_one(
        &self,
        expected: &RegistryRevision,
        operation: Uuid,
        migrations: &TenantMigrations,
    ) -> Result<Recorded<Report>>
    where
        P: NativeMaintenance,
    {
        migrations.validate(Operation::Migrate, false)?;
        let steps = migrations.for_target(self.admission.issuer(), expected.tenant_id())?;
        let plan = Plan::fleet(steps, &[], Operation::Migrate, Mode::Apply)?;
        self.apply_migration(expected, operation, &plan).await
    }

    pub(crate) async fn preview_migration(&self, id: &TenantId, plan: &Plan<'_>) -> Result<Report>
    where
        P: NativeMaintenance,
    {
        self.published(id).await?;
        self.backend
            .execute_plan(self.registry().admission_verifier()?, id, plan)
            .await
    }

    pub(crate) async fn apply_migration(
        &self,
        expected: &RegistryRevision,
        operation: Uuid,
        plan: &Plan<'_>,
    ) -> Result<Recorded<Report>>
    where
        P: NativeMaintenance,
    {
        let id = expected.tenant_id();
        self.published(id).await?;
        self.registry()
            .record_effect(
                expected,
                operation,
                DatabaseOperation::Migrate,
                self.backend
                    .execute_plan(self.registry().admission_verifier()?, id, plan),
            )
            .await
    }

    /// Retire and drain first. The existing receipt owns deletion and replay.
    pub async fn delete_retired(
        &self,
        retired: &RegistryRevision,
        operation: Uuid,
    ) -> Result<Recorded<()>> {
        let id = retired.tenant_id();
        self.published(id).await?;
        let result = self
            .registry()
            .record_effect(
                retired,
                operation,
                DatabaseOperation::Delete,
                destroy_database(&self.backend, id),
            )
            .await?;
        Ok(match result {
            Recorded::Completed(_) => Recorded::Completed(()),
            Recorded::AlreadyCompleted => Recorded::AlreadyCompleted,
        })
    }
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
impl NativePool<'_, crate::database::NativeServer> {
    pub async fn claim_migrated(
        &self,
        ready: &NativePending,
        profile: &TenantMetadata,
        migrations: &crate::database::maintenance::TenantMigrations,
    ) -> Result<RegistryRecord> {
        use crate::database::maintenance::{Mode, Operation, Plan};
        migrations.validate(Operation::Migrate, true)?;
        let id = ready.tenant_id();
        let steps = migrations.for_target(self.admission.issuer(), id)?;
        let plan = Plan::fleet(steps, &[], Operation::Migrate, Mode::Apply)?;
        self.claim_with(ready, profile, async {
            DatabaseChange::allocation(id, ready.revision(), DatabaseOperation::Migrate)
                .before()
                .await?;
            self.backend.maintain(id, &plan).await.map(Some)
        })
        .await
    }

    pub async fn migrate(
        &self,
        expected: &RegistryRevision,
        operation: Uuid,
        migrations: &crate::database::maintenance::TenantMigrations,
    ) -> Result<Recorded<crate::database::maintenance::Report>> {
        self.migrate_one(expected, operation, migrations).await
    }
}
