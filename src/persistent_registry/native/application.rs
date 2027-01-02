//! Generated applications own tenant and domain rows. Standalone registry
//! fixtures have no application schema or domain foreign key.
use super::{Driver, RegistryError, TenantId, Transaction};
use crate::{TenantKeyKind, persistent_registry::TENANT_ID_LENGTH};

fn valid_key(id: &TenantId) -> bool {
    id.namespace().is_none()
        && id.key_kind() == &TenantKeyKind::Text
        && id.as_str().chars().count() <= TENANT_ID_LENGTH
}

pub(super) async fn enabled(tx: &mut Transaction<'_>) -> laravel::Result<bool> {
    Ok(tx
        .schema()
        .foreign_keys("tenancy_domain_order")
        .await?
        .iter()
        .any(|fk| fk.foreign_table == "domains"))
}

pub(super) async fn enroll(tx: &mut Transaction<'_>, id: &TenantId) -> laravel::Result<()> {
    if !valid_key(id) {
        return Err(RegistryError::InvalidIdentity.into());
    }
    let sql = match tx.driver() {
        Driver::Postgres => "SELECT COUNT(*) FROM tenants WHERE id = $1",
        Driver::Sqlite => "SELECT COUNT(*) FROM tenants WHERE id = ?",
        _ => "SELECT COUNT(*) FROM tenants WHERE BINARY id = BINARY ?",
    };
    if tx.query(sql).bind(id.as_str()).scalar::<i64>().await? == Some(1) {
        return Ok(());
    }
    let insert = match tx.driver() {
        Driver::Postgres => "INSERT INTO tenants(id) VALUES ($1)",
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
        Driver::Postgres => "SELECT t.id FROM domains d JOIN tenants t ON t.id=d.tenant_id WHERE d.domain=$1",
        Driver::Sqlite => "SELECT t.id FROM domains d JOIN tenants t ON t.id=d.tenant_id WHERE d.domain=?",
        _ => "SELECT t.id FROM domains d JOIN tenants t ON t.id=d.tenant_id WHERE BINARY d.domain=BINARY ?",
    }).bind(name).scalar::<String>().await?;
    if !valid_key(id) || owner.as_deref() != Some(id.as_str()) {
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
            Driver::Postgres => "INSERT INTO domains(domain,tenant_id) SELECT $1,id FROM tenants WHERE id=$2",
            Driver::Sqlite => "INSERT INTO domains(domain,tenant_id) SELECT ?,id FROM tenants WHERE id=?",
            _ => "INSERT INTO domains(domain,tenant_id) SELECT ?,id FROM tenants WHERE BINARY id=BINARY ?",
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
        Driver::Postgres => "UPDATE domains SET tenant_id=(SELECT id FROM tenants WHERE id=$1) WHERE domain=$2 AND tenant_id=$3",
        Driver::Sqlite => "UPDATE domains SET tenant_id=(SELECT id FROM tenants WHERE id=?) WHERE domain=? AND tenant_id=?",
        _ => "UPDATE domains SET tenant_id=(SELECT id FROM tenants WHERE BINARY id=BINARY ?) WHERE domain=? AND BINARY tenant_id=BINARY ?",
    }).bind(to.as_str()).bind(name).bind(from.as_str()).update().await?;
    if changed != 1 {
        return Err(RegistryError::DomainConflict.into());
    }
    verify(tx, to, name).await
}
