// Combined setup for standalone fixtures. The installer publishes each feature separately.
#[path = "create_queue.rs"]
pub(crate) mod queue;
#[path = "create_sync.rs"]
pub(crate) mod sync;

pub async fn migrate(db: &laravel::db::Connection) -> laravel::Result<()> {
    queue::migrate(db).await?;
    sync::migrate(db).await
}
