use laravel::db::Transaction;

pub async fn migrate(_: &mut Transaction<'_>) -> laravel::Result<()> {
    Err(std::io::Error::other("fixture migration failed").into())
}
