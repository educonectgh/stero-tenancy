mod support;

use support::{authority, grant};

use laravel::config::database::{ConnectionConfig, Database};
use laravel::db::DatabaseManager;
use rust_tenancy_lab::{ScopeError, TenantId, require_tenant, run_tenant};

#[tokio::test]
async fn native_transaction_commit_bypasses_both_ownership_hooks() -> laravel::Result<()> {
    let issuer = authority(&["school-a", "school-b"]);
    let a: TenantId = "school-a".parse()?;
    let b: TenantId = "school-b".parse()?;
    let manager = DatabaseManager::new(&Database::default(), ".");
    manager.add_connection("tenant-a", ConnectionConfig::new("sqlite::memory:"));
    let connection = manager.connection("tenant-a")?;
    let owner = a.clone();
    manager.before_executing(move |_| Ok(require_tenant(&owner)?));
    let owner = a.clone();
    manager.before_starting_transaction(move |_, _| Ok(require_tenant(&owner)?));

    let mut transaction = run_tenant(grant(&issuer, &a), async {
        connection
            .query("CREATE TABLE records (id INTEGER PRIMARY KEY)")
            .statement()
            .await?;
        let mut transaction = connection.begin().await?;
        transaction
            .query("INSERT INTO records VALUES (1)")
            .insert()
            .await?;
        Ok::<_, laravel::Error>(transaction)
    })
    .await??;

    run_tenant(grant(&issuer, &b), async {
        let query_error = transaction
            .query("SELECT id FROM records")
            .select()
            .await
            .unwrap_err();
        assert_eq!(
            query_error.downcast_ref::<ScopeError>(),
            Some(&ScopeError::Conflict)
        );
        let savepoint_error = transaction
            .begin()
            .await
            .expect_err("savepoint must be denied");
        assert_eq!(
            savepoint_error.downcast_ref::<ScopeError>(),
            Some(&ScopeError::Conflict)
        );
        // Native commit still succeeds under the wrong scope.
        transaction.commit().await
    })
    .await??;

    let row = run_tenant(
        grant(&issuer, &a),
        connection.query("SELECT id FROM records").scalar::<i64>(),
    )
    .await??;
    assert_eq!(row, Some(1));
    Ok(())
}
