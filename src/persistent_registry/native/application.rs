//! Generated applications own tenant and domain rows. Standalone registry
//! fixtures have no application schema or domain foreign key.
use super::{Driver, RegistryError, TenantId, Transaction};
use crate::TenantKeyKind;

pub(super) async fn enabled(tx: &mut Transaction<'_>) -> laravel::Result<bool> {
    Ok(tx
        .schema()
        .foreign_keys("tenancy_domain_order")
        .await?
        .iter()
        .any(|fk| fk.foreign_table == "domains"))
}

pub(super) async fn enroll(tx: &mut Transaction<'_>, id: &TenantId) -> laravel::Result<()> {
    if id.namespace().is_some() || matches!(id.key_kind(), TenantKeyKind::Custom(_)) {
        return Err(RegistryError::InvalidStore.into());
    }
    let sql = match tx.driver() {
        Driver::Postgres => "SELECT COUNT(*) FROM tenants WHERE CAST(id AS TEXT) = $1",
        Driver::Sqlite => "SELECT COUNT(*) FROM tenants WHERE CAST(id AS TEXT) = ?",
        _ => "SELECT COUNT(*) FROM tenants WHERE BINARY CAST(id AS CHAR) = BINARY ?",
    };
    if tx.query(sql).bind(id.as_str()).scalar::<i64>().await? == Some(1) {
        return Ok(());
    }
    let insert = match (tx.driver(), id.key_kind()) {
        (Driver::Postgres, TenantKeyKind::Uuid) => {
            "INSERT INTO tenants(id) VALUES (CAST($1::text AS uuid))"
        }
        (Driver::Postgres, TenantKeyKind::SignedInteger | TenantKeyKind::UnsignedInteger) => {
            "INSERT INTO tenants(id) VALUES (CAST($1::text AS bigint))"
        }
        (Driver::Postgres, _) => "INSERT INTO tenants(id) VALUES ($1)",
        _ => "INSERT INTO tenants(id) VALUES (?)",
    };
    tx.query(insert).bind(id.as_str()).statement().await?;
    if tx.query(sql).bind(id.as_str()).scalar::<i64>().await? != Some(1) {
        return Err(RegistryError::InvalidStore.into());
    }
    Ok(())
}

pub(super) async fn verify(
    tx: &mut Transaction<'_>,
    id: &TenantId,
    name: &str,
) -> laravel::Result<()> {
    let owner = tx.query(match tx.driver() {
        Driver::Postgres => "SELECT CAST(t.id AS TEXT) FROM domains d JOIN tenants t ON t.id=d.tenant_id WHERE d.domain=$1",
        Driver::Sqlite => "SELECT CAST(t.id AS TEXT) FROM domains d JOIN tenants t ON t.id=d.tenant_id WHERE d.domain=?",
        _ => "SELECT CAST(t.id AS CHAR) FROM domains d JOIN tenants t ON t.id=d.tenant_id WHERE BINARY d.domain=BINARY ?",
    }).bind(name).scalar::<String>().await?;
    if owner.as_deref() != Some(id.as_str()) {
        return Err(RegistryError::DomainConflict.into());
    }
    Ok(())
}

pub(super) async fn bind(
    tx: &mut Transaction<'_>,
    id: &TenantId,
    name: &str,
) -> laravel::Result<()> {
    let exists = tx
        .query(match tx.driver() {
            Driver::Postgres => "SELECT COUNT(*) FROM domains WHERE domain=$1",
            _ => "SELECT COUNT(*) FROM domains WHERE domain=?",
        })
        .bind(name)
        .scalar::<i64>()
        .await?;
    if exists == Some(0) {
        tx.query(match tx.driver() {
            Driver::Postgres => "INSERT INTO domains(domain,tenant_id) SELECT $1,id FROM tenants WHERE CAST(id AS TEXT)=$2",
            Driver::Sqlite => "INSERT INTO domains(domain,tenant_id) SELECT ?,id FROM tenants WHERE CAST(id AS TEXT)=?",
            _ => "INSERT INTO domains(domain,tenant_id) SELECT ?,id FROM tenants WHERE BINARY CAST(id AS CHAR)=BINARY ?",
        }).bind(name).bind(id.as_str()).statement().await?;
    }
    verify(tx, id, name).await
}

pub(super) async fn transfer(
    tx: &mut Transaction<'_>,
    from: &TenantId,
    to: &TenantId,
    name: &str,
) -> laravel::Result<()> {
    let changed = tx.query(match tx.driver() {
        Driver::Postgres => "UPDATE domains SET tenant_id=(SELECT id FROM tenants WHERE CAST(id AS TEXT)=$1) WHERE domain=$2 AND CAST(tenant_id AS TEXT)=$3",
        Driver::Sqlite => "UPDATE domains SET tenant_id=(SELECT id FROM tenants WHERE CAST(id AS TEXT)=?) WHERE domain=? AND CAST(tenant_id AS TEXT)=?",
        _ => "UPDATE domains SET tenant_id=(SELECT id FROM tenants WHERE BINARY CAST(id AS CHAR)=BINARY ?) WHERE domain=? AND BINARY CAST(tenant_id AS CHAR)=BINARY ?",
    }).bind(to.as_str()).bind(name).bind(from.as_str()).update().await?;
    if changed != 1 {
        return Err(RegistryError::DomainConflict.into());
    }
    verify(tx, to, name).await
}
