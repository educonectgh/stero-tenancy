use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    println!("Built central test schema");
    tx.schema()
        .create("schools", |table| {
            table.id();
            table.string("name");
        })
        .await
}
