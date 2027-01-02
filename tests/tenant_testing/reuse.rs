use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use stero_tenancy::testing::RefreshTenancy;

pub(crate) static BUILDS: AtomicUsize = AtomicUsize::new(0);
db::migrations!(fn counted = "tests/fixtures/testing/count");
db::migrations!(fn interrupted = "tests/fixtures/testing/interrupted");

pub(crate) static PROVISIONING_BUILDS: AtomicUsize = AtomicUsize::new(0);
pub(crate) static PROVISIONING_PAUSED: tokio::sync::Notify = tokio::sync::Notify::const_new();

#[tokio::test]
async fn pooled_provisioning_removes_partial_schema_on_retry() -> Result<()> {
    let suite = RefreshTenancy::new(configure, central(), interrupted())?;
    let app = suite.test().await?;
    let id: stero_tenancy::TenantId = "north".parse()?;
    let mut provisioning = Box::pin(app.create_tenant_as(id.clone()));
    tokio::select! {
        result = &mut provisioning => panic!("provisioning returned before interruption: {:?}", result.err()),
        () = PROVISIONING_PAUSED.notified() => {}
    }
    drop(provisioning);
    assert!(app.tenant(&id).is_err());

    let school = app.create_tenant_as(id).await?;
    app.as_tenant(&school, async |db| {
        db.assert_database_empty("partial_records").await;
        Ok(())
    })
    .await?;
    assert_eq!(PROVISIONING_BUILDS.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn fixtures_boot_against_migrated_databases_and_keep_application_paths() -> Result<()> {
    let project = tempfile::tempdir()?;
    let application_path = project.path().to_owned();
    let schema_path = application_path.join("database/schema");
    std::fs::create_dir_all(&schema_path)?;
    std::fs::write(
        schema_path.join("central-schema.dump"),
        "invalid fixture dump",
    )?;
    std::fs::write(
        schema_path.join("tenant-schema.dump"),
        "invalid fixture dump",
    )?;
    let configure = move || {
        let path = application_path.clone();
        let expected_path = path.clone();
        configure()
            .with_config(move |config, _| config.app.base_path = path)
            .booted(move |_| async move {
                assert_eq!(laravel::config().app.base_path, expected_path);
                let connection = db::default_connection()?;
                let table = if require_central().is_ok() {
                    "schools"
                } else {
                    "students"
                };
                assert!(connection.schema().has_table(table).await?);
                Ok::<_, laravel::Error>(())
            })
    };

    let fresh = TenancyTest::new(configure.clone(), central(), tenant()).await?;
    fresh.create_tenant().await?;
    let suite = RefreshTenancy::new(configure, central(), tenant())?;
    suite.test().await?.create_tenant().await?;
    Ok(())
}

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
    let visit = async |app: &TenancyTest, school: &TenantSnapshot, name: &str| {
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
