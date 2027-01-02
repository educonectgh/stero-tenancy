use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use stero_tenancy::testing::{RefreshTenancy, TestApp, tenant_test};

pub(crate) static BUILDS: AtomicUsize = AtomicUsize::new(0);
db::migrations!(fn counted = "tests/fixtures/testing/count");

async fn database_file() -> Result<String> {
    Ok(db::default_connection()?
        .query("SELECT file FROM pragma_database_list WHERE name='main'")
        .scalar::<String>()
        .await?
        .unwrap())
}

async fn write(app: &Application) -> Result<String> {
    app.assert_database_empty("records").await;
    db::transaction(async |tx| {
        tx.query("INSERT INTO records(value) VALUES ('committed')")
            .statement()
            .await?;
        Ok(())
    })
    .await?;
    app.assert_database_has("records", json!({"id":1,"value":"committed"}))
        .await;
    database_file().await
}

#[tokio::test]
async fn leases_reuse_schema_and_roll_back_committed_writes() -> Result<()> {
    let suite = RefreshTenancy::new(configure, counted(), counted())?;
    let run = async || {
        let app = suite.test().await?;
        let school = app.create_tenant().await?;
        let central = app.central(async |db| write(db).await).await?;
        let tenant = app.as_tenant(&school, async |db| write(db).await).await?;
        assert_ne!(central, tenant);
        Ok::<_, laravel::Error>((central, tenant))
    };
    let files = run().await?;
    assert!(!files.0.is_empty());
    assert_eq!(run().await?, files);
    assert_eq!(BUILDS.load(Ordering::SeqCst), 2);
    drop(suite);
    assert!(!std::path::Path::new(&files.0).exists());
    assert!(!std::path::Path::new(&files.1).exists());
    Ok(())
}

#[tokio::test]
async fn overlapping_leases_of_the_same_school_are_private() -> Result<()> {
    let suite = RefreshTenancy::new(configure, central(), tenant())?;
    let (first, second) = tokio::try_join!(suite.test(), suite.test())?;
    let (a, b) = tokio::try_join!(first.create_tenant(), second.create_tenant())?;
    assert_eq!(a.tenant_id(), b.tenant_id());
    let visit = async |app: &TestApp, school: &TenantSnapshot, name: &str| {
        app.as_tenant(school, async |db| {
            seed(name).await?;
            db.get("/student").await.assert_ok().assert_see(name);
            database_file().await
        })
        .await
    };
    let (north, south) = tokio::try_join!(visit(&first, &a, "Ama"), visit(&second, &b, "Esi"))?;
    assert_ne!(north, south);
    assert!(first.as_tenant(&b, async |_| Ok(())).await.is_err());
    Ok(())
}

#[tenant_test(crate::app::TENANCY)]
async fn automatic_fixture_supports_explicit_suite(app: TestApp) -> Result<()> {
    let tenant = app.create_tenant().await?;
    assert_eq!(tenant.factory::<Student>().create().await?.id, 1);
    Ok(())
}

#[tokio::test]
async fn panic_and_cancellation_release_dirty_slots() -> Result<()> {
    let suite = std::sync::Arc::new(RefreshTenancy::new(configure, central(), tenant())?);
    for panic in [true, false] {
        let pool = suite.clone();
        let (sent, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let app = pool.test().await.unwrap();
            let school = app.create_tenant().await.unwrap();
            app.as_tenant(&school, async |_| {
                seed("dirty").await?;
                sent.send(database_file().await?).unwrap();
                if panic {
                    panic!("fixture panic");
                }
                std::future::pending::<Result<()>>().await
            })
            .await
            .unwrap();
        });
        let file = ready.await?;
        if !panic {
            task.abort();
        }
        let exit = task.await.unwrap_err();
        assert!(if panic {
            exit.is_panic()
        } else {
            exit.is_cancelled()
        });
        let app = suite.test().await?;
        let school = app.create_tenant().await?;
        app.as_tenant(&school, async |db| {
            assert_eq!(database_file().await?, file);
            db.assert_database_empty("students").await;
            Ok(())
        })
        .await?;
    }
    Ok(())
}
