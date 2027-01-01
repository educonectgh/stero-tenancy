#![cfg(feature = "sqlite")]
use laravel::{Result, db};
use stero_tenancy::{TenantId, current_tenant, database::testing::TenantTest};

#[derive(db::FromRow)]
struct Student {
    name: String,
}

async fn isolated_pair(case: usize) -> Result<()> {
    let a: TenantId = format!("school-{case}").parse()?;
    let b: TenantId = "other".parse()?;
    let app = TenantTest::refresh(&[a.clone(), b.clone()], async |id, tx| {
        tx.schema()
            .create("students", |table| {
                table.id();
                table.string("name");
            })
            .await?;
        tx.query("INSERT INTO students (id, name) VALUES (1, ?)")
            .bind(id.as_str())
            .statement()
            .await?;
        Ok(())
    })
    .await?;
    let escaped = app
        .as_tenant(&a, async |db| {
            assert_eq!(current_tenant()?, a);
            assert_eq!(
                db.find::<Student>("students", 1).await?.unwrap().name,
                a.as_str()
            );
            assert_eq!(db.update_text("students", 1, "name", "changed").await?, 1);
            Ok(db)
        })
        .await?;
    assert!(current_tenant().is_err());
    app.as_tenant(&b, async |db| {
        assert!(escaped.find::<Student>("students", 1).await.is_err());
        assert_eq!(
            db.find::<Student>("students", 1).await?.unwrap().name,
            b.as_str()
        );
        Ok(())
    })
    .await?;
    assert!(
        app.as_tenant(&"unknown".parse()?, async |_| Ok(()))
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn isolated_students() -> Result<()> {
    isolated_pair(0).await
}

#[tokio::test]
#[ignore = "explicit throughput check"]
async fn thousand_isolated_pairs() -> Result<()> {
    let started = std::time::Instant::now();
    for case in 0..1000 {
        isolated_pair(case).await?;
    }
    assert!(started.elapsed().as_secs() < 600);
    Ok(())
}
