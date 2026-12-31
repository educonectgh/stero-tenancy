//! Central domain observations. An owner is not an execution grant.
use super::RegistryError;
#[cfg(feature = "sqlite")]
use super::{
    RegistryRecord, RegistryRevision, SqliteRegistry, StoredRecord, TenantId, Transaction, db,
};

#[cfg(feature = "sqlite")]
pub(super) async fn install(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(
        "CREATE TABLE tenancy_aliases (
            domain TEXT PRIMARY KEY NOT NULL,
            identity BLOB NOT NULL REFERENCES tenancy_registry(identity)
        )",
    )
    .statement()
    .await?;
    tx.query("CREATE INDEX tenancy_alias_owner ON tenancy_aliases(identity)")
        .statement()
        .await?;
    tx.query(
        "CREATE VIEW tenancy_domains AS
         SELECT primary_domain AS domain, identity, 1 AS preferred
         FROM tenancy_registry WHERE primary_domain IS NOT NULL
         UNION ALL SELECT domain, identity, 0 FROM tenancy_aliases",
    )
    .statement()
    .await?;
    Ok(())
}

pub(super) fn normalize(raw: &str) -> Result<String, RegistryError> {
    if raw.len() > 253
        || !raw.contains('.')
        || !raw
            .rsplit('.')
            .next()
            .is_some_and(|s| s.bytes().any(|b| b.is_ascii_alphabetic()))
        || raw.split('.').any(|s| {
            s.is_empty()
                || s.len() > 63
                || s.starts_with('-')
                || s.ends_with('-')
                || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err(RegistryError::InvalidDomain);
    }
    Ok(raw.to_ascii_lowercase())
}

#[cfg(feature = "sqlite")]
#[derive(db::FromRow)]
struct Name {
    domain: String,
}

#[cfg(feature = "sqlite")]
pub(super) async fn names(tx: &mut Transaction<'_>, id: &TenantId) -> laravel::Result<Vec<String>> {
    let rows = tx
        .query(
            "SELECT domain FROM tenancy_domains WHERE identity = ? ORDER BY preferred DESC, domain",
        )
        .bind(id.canonical_bytes())
        .select_as::<Name>()
        .await?;
    Ok(rows.into_iter().map(|row| row.domain).collect())
}

#[cfg(feature = "sqlite")]
pub(super) async fn clear(tx: &mut Transaction<'_>, id: &TenantId) -> laravel::Result<()> {
    tx.query("DELETE FROM tenancy_aliases WHERE identity = ?")
        .bind(id.canonical_bytes())
        .delete()
        .await?;
    tx.query("UPDATE tenancy_registry SET primary_domain = NULL WHERE identity = ?")
        .bind(id.canonical_bytes())
        .statement()
        .await?;
    Ok(())
}

// Revision CAS obtains the SQLite writer before checking the shared namespace.
// A busy snapshot must fail the transaction, never continue from stale reads.
#[cfg(feature = "sqlite")]
async fn bump(
    tx: &mut Transaction<'_>,
    expected: &RegistryRevision,
) -> laravel::Result<RegistryRecord> {
    if expected.number() == i64::MAX {
        return Err(RegistryError::RevisionExhausted.into());
    }
    let record = tx
        .query(
            "UPDATE tenancy_registry SET revision = revision + 1
             WHERE identity = ? AND revision = ? AND active = 1
             RETURNING identity, revision, active, metadata",
        )
        .bind(expected.tenant_id().canonical_bytes())
        .bind(expected.number())
        .update_returning_as::<StoredRecord>()
        .await?
        .ok_or(RegistryError::StaleRevision)?
        .validate(&expected.registry_id)?;
    if record.tenant_id() != expected.tenant_id()
        || record.revision().number() != expected.number() + 1
        || !record.is_active()
    {
        return Err(RegistryError::CorruptRecord.into());
    }
    Ok(record)
}

#[cfg(feature = "sqlite")]
pub(super) async fn write(
    tx: &mut Transaction<'_>,
    id: &TenantId,
    domains: &[String],
) -> laravel::Result<()> {
    for (index, domain) in domains.iter().enumerate() {
        if normalize(domain)? != *domain {
            return Err(RegistryError::CorruptRecord.into());
        }
        if tx
            .query("SELECT domain FROM tenancy_domains WHERE domain = ?")
            .bind(domain.clone())
            .select_one_as::<Name>()
            .await?
            .is_some()
        {
            return Err(RegistryError::DomainConflict.into());
        }
        let sql = if index == 0 {
            "UPDATE tenancy_registry SET primary_domain = ? WHERE identity = ?"
        } else {
            "INSERT INTO tenancy_aliases(domain, identity) VALUES (?, ?)"
        };
        tx.query(sql)
            .bind(domain.clone())
            .bind(id.canonical_bytes())
            .statement()
            .await?;
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
impl SqliteRegistry {
    /// Resolve a bare ASCII hostname under central authority. Keep the returned
    /// revision for freshness checks. This does not authenticate a request.
    pub async fn resolve_domain(&self, host: &str) -> laravel::Result<Option<RegistryRecord>> {
        self.authority.require_central()?;
        let domain = normalize(host)?;
        self.transact(async |tx| {
            let mut rows = tx
                .query(
                    "SELECT r.identity, r.revision, r.active, r.metadata FROM tenancy_domains d
                     JOIN tenancy_registry r ON r.identity = d.identity WHERE d.domain = ? LIMIT 2",
                )
                .bind(domain)
                .select_as::<StoredRecord>()
                .await?;
            if rows.len() > 1 {
                return Err(RegistryError::DomainConflict.into());
            }
            let record = rows
                .pop()
                .map(|row| row.validate(&self.registry_id))
                .transpose()?;
            if record.as_ref().is_some_and(|r| !r.is_active()) {
                return Err(RegistryError::StaleRevision.into());
            }
            Ok(record)
        })
        .await
    }

    /// Replace all names atomically. Primary first, followed by aliases.
    /// An empty slice releases all names. Even a no-op rotates the revision.
    pub async fn replace_domains(
        &self,
        owner: &RegistryRevision,
        hosts: &[&str],
    ) -> laravel::Result<RegistryRecord> {
        let attempt =
            self.authority
                .attempt(crate::audit::Action::Domains, Some(owner.tenant_id()), None);
        attempt.finish(self.try_replace_domains(owner, hosts).await)
    }

    async fn try_replace_domains(
        &self,
        owner: &RegistryRevision,
        hosts: &[&str],
    ) -> laravel::Result<RegistryRecord> {
        self.authority.require_central()?;
        self.verify_store_revision(owner)?;
        let domains = hosts
            .iter()
            .map(|s| normalize(s))
            .collect::<Result<Vec<_>, _>>()?;
        self.transact(async |tx| {
            let record = bump(tx, owner).await?;
            if self.observer.is_some() {
                let previous = names(tx, owner.tenant_id()).await?;
                self.notify(
                    tx,
                    super::lifecycle::diff(&[(owner.tenant_id(), &previous, &domains)]),
                )
                .await?;
            }
            clear(tx, owner.tenant_id()).await?;
            write(tx, owner.tenant_id(), &domains).await?;
            Ok(record)
        })
        .await
    }

    /// List primary first, then aliases sorted by normalized name.
    pub async fn domains(&self, owner: &RegistryRevision) -> laravel::Result<Vec<String>> {
        self.authority.require_central()?;
        self.verify_store_revision(owner)?;
        self.transact(async |tx| self.active_domains(tx, owner).await)
            .await
    }

    pub(crate) async fn active_domains(
        &self,
        tx: &mut Transaction<'_>,
        owner: &RegistryRevision,
    ) -> laravel::Result<Vec<String>> {
        let row = self
            .read_record(tx, owner.tenant_id())
            .await?
            .filter(|row| row.is_active() && row.revision() == owner)
            .ok_or(RegistryError::StaleRevision)?;
        names(tx, row.tenant_id()).await
    }

    /// Move one name under central authority, fencing both observations.
    /// Promote the first sorted alias if needed. Preserve the recipient's primary.
    pub async fn transfer_domain(
        &self,
        host: &str,
        from: &RegistryRevision,
        to: &RegistryRevision,
    ) -> laravel::Result<(RegistryRecord, RegistryRecord)> {
        let attempt = self.authority.attempt(
            crate::audit::Action::Transfer,
            Some(from.tenant_id()),
            Some(to.tenant_id()),
        );
        attempt.finish(self.try_transfer_domain(host, from, to).await)
    }

    async fn try_transfer_domain(
        &self,
        host: &str,
        from: &RegistryRevision,
        to: &RegistryRevision,
    ) -> laravel::Result<(RegistryRecord, RegistryRecord)> {
        self.authority.require_central()?;
        self.verify_store_revision(from)?;
        self.verify_store_revision(to)?;
        if from.tenant_id() == to.tenant_id() {
            return Err(RegistryError::DomainConflict.into());
        }
        let domain = normalize(host)?;
        self.transact(async |tx| {
            let source = bump(tx, from).await?;
            let target = bump(tx, to).await?;
            let mut old = names(tx, from.tenant_id()).await?;
            let mut new = names(tx, to.tenant_id()).await?;
            let index = old
                .iter()
                .position(|s| s == &domain)
                .ok_or(RegistryError::DomainConflict)?;
            let before = self.observer.as_ref().map(|_| (old.clone(), new.clone()));
            new.push(old.remove(index));
            if let Some((source_names, target_names)) = before {
                self.notify(
                    tx,
                    super::lifecycle::diff(&[
                        (from.tenant_id(), &source_names, &old),
                        (to.tenant_id(), &target_names, &new),
                    ]),
                )
                .await?;
            }
            clear(tx, from.tenant_id()).await?;
            clear(tx, to.tenant_id()).await?;
            write(tx, from.tenant_id(), &old).await?;
            write(tx, to.tenant_id(), &new).await?;
            Ok((source, target))
        })
        .await
    }
}
