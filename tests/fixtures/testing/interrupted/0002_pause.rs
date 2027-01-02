use laravel::db::Transaction;
use std::sync::atomic::Ordering;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    if crate::reuse::PROVISIONING_BUILDS.load(Ordering::SeqCst) == 1 {
        tx.query("INSERT INTO partial_records (id) VALUES (1)")
            .statement()
            .await?;
        crate::reuse::PROVISIONING_PAUSED.notify_one();
        std::future::pending().await
    } else {
        Ok(())
    }
}
