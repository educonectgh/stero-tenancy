use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    crate::reuse::BUILDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    tx.query("CREATE TABLE records (id INTEGER PRIMARY KEY AUTOINCREMENT, value TEXT)")
        .statement()
        .await?;
    Ok(())
}
