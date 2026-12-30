use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    if rust_tenancy_lab::current_tenant()?.as_str() != "a"
        || laravel::db::connection("central").is_ok()
        || laravel::db::default_connection()?.name() != "tenant"
    {
        return Err(std::io::Error::other("host connection leaked into tenant migration").into());
    }
    tx.schema()
        .create("classrooms", |table| {
            table.big_integer("id").primary();
        })
        .await
}
