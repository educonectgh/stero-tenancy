use laravel::db::Transaction;
use std::sync::atomic::Ordering;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    crate::reuse::PROVISIONING_BUILDS.fetch_add(1, Ordering::SeqCst);
    tx.query("CREATE TABLE partial_records (id INTEGER PRIMARY KEY)")
        .statement()
        .await?;
    Ok(())
}
