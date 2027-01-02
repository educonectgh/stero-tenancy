//! Ten scenarios for each of 100 fixture pairs, independently selectable by libtest.
use super::*;

async fn scenario(case: &str, marker: &str) -> Result<()> {
    let (mut app, a, b) = if std::env::var("TENANCY_BENCH_MODE").as_deref() == Ok("fresh") {
        with_schools(TenancyTest::new(configure, central(), tenant()).await?).await?
    } else {
        schools().await?
    };
    let north = format!("Ama-{marker}");
    let south = format!("Kofi-{marker}");
    let insert = async |owner: &TenantSnapshot, name: &str| {
        app.as_tenant(owner, async |school| {
            seed(name).await?;
            school
                .assert_database_has("students", json!({"id":1,"name":name}))
                .await;
            db::default_connection()
        })
        .await
    };
    let (escaped, _) = tokio::try_join!(insert(&a, &north), insert(&b, &south))?;
    let read = async |owner: &TenantSnapshot, name: &str| {
        app.as_tenant(owner, async |school| {
            school
                .get("/student")
                .await
                .assert_ok()
                .assert_see(&format!("{}/{name}", owner.tenant_id().as_str()));
            Ok(())
        })
        .await
    };
    match case {
        "parallel" => {
            tokio::try_join!(read(&a, &north), read(&b, &south))?;
        }
        "authenticated" => {
            let teacher = app
                .tenant(a.tenant_id())?
                .factory::<User>()
                .create()
                .await?;
            let peer = app
                .tenant(b.tenant_id())?
                .factory::<User>()
                .create()
                .await?;
            assert_eq!(teacher.id, peer.id);
            app.acting_as(&teacher)
                .on_tenant(&a)
                .get("/students/1")
                .await
                .assert_ok()
                .assert_see(&north);
            app.acting_as(&teacher)
                .on_tenant(&b)
                .get("/students/1")
                .await
                .assert_forbidden()
                .assert_dont_see(&south);
            app.acting_as(&peer)
                .on_tenant(&b)
                .get("/students/1")
                .await
                .assert_ok()
                .assert_see(&south);
        }
        "central" => {
            app.central(async |central| {
                db::default_connection()?
                    .query("INSERT INTO schools VALUES (1,?)")
                    .bind(marker)
                    .statement()
                    .await?;
                read(&a, &north).await?;
                require_central()?;
                central
                    .assert_database_has("schools", json!({"id":1,"name":marker}))
                    .await;
                Ok(())
            })
            .await?;
        }
        "update" => {
            app.as_tenant(&a, async |_| {
                db::default_connection()?
                    .query("UPDATE students SET name='Esi' WHERE id=1")
                    .update()
                    .await?;
                Ok(())
            })
            .await?;
            read(&a, "Esi").await?;
            read(&b, &south).await?;
        }
        "delete" => {
            app.as_tenant(&a, async |school| {
                db::default_connection()?
                    .query("DELETE FROM students WHERE id=1")
                    .delete()
                    .await?;
                school.assert_database_empty("students").await;
                Ok(())
            })
            .await?;
            read(&b, &south).await?;
        }
        "escaped" => {
            app.as_tenant(&b, async |_| {
                assert!(
                    escaped
                        .query("DELETE FROM students")
                        .delete()
                        .await
                        .is_err()
                );
                Ok(())
            })
            .await?;
            read(&a, &north).await?;
        }
        "nested" => {
            app.as_tenant(&a, async |_| {
                assert!(read(&b, &south).await.is_err());
                read(&a, &north).await
            })
            .await?;
        }
        "unknown" => {
            assert!(app.tenant(&"unknown".parse()?).is_err());
            assert!(app.create_tenant_as(a.tenant_id().clone()).await.is_err());
            app.as_tenant(&a, async |school| {
                school.assert_database_count("students", 1).await;
                Ok(())
            })
            .await?;
        }
        "refresh" => {
            app.refresh().await?;
            let fresh = app.create_tenant_as(a.tenant_id().clone()).await?;
            assert!(app.as_tenant(&a, async |_| Ok(())).await.is_err());
            app.as_tenant(&fresh, async |school| {
                school.assert_database_empty("students").await;
                Ok(())
            })
            .await?;
        }
        "rollback" => {
            app.as_tenant(&a, async |_| {
                let failed = db::default_connection()?
                    .transaction(async |tx| {
                        tx.query("DELETE FROM students").delete().await?;
                        Err::<(), _>(std::io::Error::other("rollback fixture").into())
                    })
                    .await;
                assert!(failed.is_err());
                Ok(())
            })
            .await?;
            read(&a, &north).await?;
        }
        _ => unreachable!(),
    }
    assert!(current_tenant().is_err());
    assert!(require_central().is_err());
    Ok(())
}

fn run(case: &str, marker: &str) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(scenario(case, marker))
}

macro_rules! cases {
    ($($case:ident),*) => {$(
        #[test]
        #[ignore = "run scripts/benchmark-tenancy.sh"]
        fn $case() -> laravel::Result<()> {
            super::super::run(stringify!($case), module_path!())
        }
    )*};
}
macro_rules! pairs {
    ($($unit:ident),*) => {$(
        mod $unit {
            cases!(parallel,authenticated,central,update,delete,escaped,nested,unknown,refresh,rollback);
        }
    )*};
}
macro_rules! groups {
    ($($group:ident),*) => {$(
        mod $group { pairs!(p0,p1,p2,p3,p4,p5,p6,p7,p8,p9); }
    )*};
}
groups!(g0, g1, g2, g3, g4, g5, g6, g7, g8, g9);
