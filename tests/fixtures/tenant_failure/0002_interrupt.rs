use laravel::db::Connection;

pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    db.schema()
        .create("interrupted", |table| {
            table.big_integer("id").primary();
        })
        .await?;
    Err(std::io::Error::other("synthetic failure after DDL").into())
}
