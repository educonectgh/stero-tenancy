use super::*;

async fn enabled(tx: &mut Transaction<'_>, id: &TenantId) -> Result<bool> {
    Ok(tx
        .query("SELECT enabled FROM tenancy_maintenance WHERE identity=?")
        .bind(id.canonical_bytes())
        .scalar::<i64>()
        .await?
        == Some(1))
}

pub(in crate::persistent_registry) async fn admit(
    tx: &mut Transaction<'_>,
    rev: &RegistryRevision,
    bypass: Option<[u8; 32]>,
) -> Result<()> {
    if !tx.schema().has_table("tenancy_maintenance").await? || !enabled(tx, rev.tenant_id()).await?
    {
        return if bypass.is_none() {
            Ok(())
        } else {
            Err(stale())
        };
    }
    let digest = bypass.ok_or(RegistryError::Maintenance)?;
    let count=tx.query("DELETE FROM tenancy_exceptions WHERE digest=? AND identity=? AND revision=? AND expires>?")
        .bind(digest.to_vec()).bind(rev.tenant_id().canonical_bytes()).bind(rev.number()).bind(now()?).delete().await?;
    if count != 1 {
        return Err(RegistryError::Maintenance.into());
    }
    Ok(())
}

impl SqliteRegistry {
    pub async fn in_maintenance(&self, id: &TenantId) -> Result<bool> {
        self.transact(async |tx| enabled(tx, id).await).await
    }

    /// Enter or exit maintenance, invalidating stale grants and all previous
    /// exceptions. A request with an already-applied state emits no new event.
    pub async fn set_maintenance(
        &self,
        expected: &RegistryRevision,
        on: bool,
    ) -> Result<RegistryRecord> {
        self.verify_store_revision(expected)?;
        let id = expected.tenant_id();
        let record = self
            .transact(async |tx| {
                let row = self.read_record(tx, id).await?.ok_or_else(stale)?;
                if !row.is_active() || row.revision() != expected {
                    return Err(stale());
                }
                if enabled(tx, id).await? == on {
                    return Ok(row);
                }
                let changed = tx
                    .query(
                        "UPDATE tenancy_registry SET revision=revision+1
                WHERE identity=? AND active=1 AND revision=? AND revision<9223372036854775807",
                    )
                    .bind(id.canonical_bytes())
                    .bind(expected.number())
                    .statement()
                    .await?;
                if changed.rows_affected() != 1 {
                    return Err(stale());
                }
                tx.query(
                    "INSERT INTO tenancy_maintenance(identity,enabled) VALUES(?,?)
                ON CONFLICT(identity) DO UPDATE SET enabled=excluded.enabled",
                )
                .bind(id.canonical_bytes())
                .bind(i64::from(on))
                .statement()
                .await?;
                tx.query("DELETE FROM tenancy_exceptions WHERE identity=?")
                    .bind(id.canonical_bytes())
                    .delete()
                    .await?;
                emit(
                    tx,
                    id,
                    if on {
                        EventKind::MaintenanceOn
                    } else {
                        EventKind::MaintenanceOff
                    },
                )
                .await?;
                self.read_record(tx, id).await?.ok_or_else(stale)
            })
            .await?;
        maintenance_changed(expected, &record, on).await;
        Ok(record)
    }

    /// Issue a short-lived bearer exception. Never log or include it in a URL.
    /// The holder must separately satisfy the application's authorization policy.
    pub async fn maintenance_bypass(
        &self,
        expected: &RegistryRevision,
        ttl: Duration,
    ) -> Result<String> {
        self.verify_store_revision(expected)?;
        if ttl.as_millis() == 0 || ttl > Duration::from_secs(3600) {
            return Err(invalid());
        }
        let id = expected.tenant_id();
        self.transact(async |tx| {
            let row = self.read_record(tx, id).await?.ok_or_else(stale)?;
            if !row.is_active() || row.revision() != expected || !enabled(tx, id).await? {
                return Err(stale());
            }
            let time = now()?;
            tx.query("DELETE FROM tenancy_exceptions WHERE expires<=?")
                .bind(time)
                .delete()
                .await?;
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes).map_err(|_| invalid())?;
            let token = crate::resources::hex(&bytes);
            tx.query(
                "INSERT INTO tenancy_exceptions(digest,identity,revision,expires) VALUES(?,?,?,?)",
            )
            .bind(Sha256::digest(token.as_bytes()).to_vec())
            .bind(id.canonical_bytes())
            .bind(expected.number())
            .bind(time + i64::try_from(ttl.as_millis())?)
            .statement()
            .await?;
            Ok(token)
        })
        .await
    }
}
