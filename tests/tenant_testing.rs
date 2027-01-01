#![cfg(feature = "testing")]
use laravel::{
    Application, Result,
    auth::{Authenticatable, Authenticated, RememberToken},
    db,
    foundation::ApplicationBuilder,
    hash::PasswordHash,
    model::{self, Faker, IntoCreate, create, factory, model},
    testing::{InteractsWithDatabase, MakesHttpRequests},
    time::Timestamp,
};
use serde_json::json;
use stero_tenancy::{TenantSnapshot, current_tenant, require_central, testing::TenancyTest};

db::migrations!(fn central = "tests/fixtures/testing/central");
db::migrations!(fn tenant = "tests/fixtures/testing/tenant");
db::migrations!(fn failing = "tests/fixtures/testing/failing");

#[path = "tenant_testing/workload.rs"]
mod workload;

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[factory(User)]
pub struct UserFactory;

impl UserFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<User> {
        create!(User {
            name: fake.name(),
            email: fake.email(),
            password: "fixture-password"
        })
    }
}

async fn student() -> Result<String> {
    let name = db::default_connection()?
        .query("SELECT name FROM students WHERE id=1")
        .scalar::<String>()
        .await?
        .unwrap();
    Ok(format!("{}/{}", current_tenant()?.as_str(), name))
}

fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_routing(|routing, _| {
            routing.web(|router| {
                router.get("/student", student);
                router.get("/me", |user: Authenticated<User>| async move {
                    user.name.clone()
                });
            });
        })
}

async fn schools() -> Result<(TenancyTest, TenantSnapshot, TenantSnapshot)> {
    let mut app = TenancyTest::new(configure, central(), tenant()).await?;
    let a = app.create_tenant_as("north".parse()?).await?;
    let b = app.create_tenant_as("south".parse()?).await?;
    Ok((app, a, b))
}

async fn seed(name: &str) -> Result<()> {
    db::default_connection()?
        .query("INSERT INTO students VALUES (1,?)")
        .bind(name)
        .statement()
        .await?;
    Ok(())
}

#[tokio::test]
async fn failed_migration_releases_the_fixture_id() -> Result<()> {
    let mut app = TenancyTest::new(configure, central(), failing()).await?;
    let id = "north".parse::<stero_tenancy::TenantId>()?;
    for _ in 0..2 {
        let Err(error) = app.create_tenant_as(id.clone()).await else {
            panic!("failed migration activated a tenant");
        };
        assert!(
            error.to_string().contains("fixture migration failed"),
            "{error}"
        );
        assert!(app.tenant(&id).is_err());
        assert!(current_tenant().is_err());
    }
    Ok(())
}

#[tokio::test]
async fn fresh_databases_ignore_host_connections_and_reset_central_rows() -> Result<()> {
    let mut app = TenancyTest::new(
        || {
            configure().with_config(|config, _| {
                config.database.default = "host".into();
                config.database.add_connection(
                    "host",
                    laravel::config::database::ConnectionConfig::sqlite(
                        laravel::config::database::SqliteOptions::new().in_memory(true),
                    ),
                );
            })
        },
        central(),
        tenant(),
    )
    .await?;
    let a = app.create_tenant().await?;
    let b = app.create_tenant().await?;
    assert_ne!(a.tenant_id(), b.tenant_id());
    app.central(async |_| {
        assert!(db::connection("host").is_err());
        db::default_connection()?
            .query("INSERT INTO schools VALUES (1,'North')")
            .statement()
            .await?;
        Ok(())
    })
    .await?;
    app.as_tenant(&a, async |_| {
        assert!(db::connection("host").is_err());
        Ok(())
    })
    .await?;
    app.refresh().await?;
    app.central(async |central| {
        central.assert_database_empty("schools").await;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn authenticated_factory_and_independent_ledgers() -> Result<()> {
    let (app, a, b) = schools().await?;
    app.central(async |central| {
        central
            .assert_database_has("migrations", json!({"migration":"0001_schools"}))
            .await;
        assert!(
            !db::default_connection()?
                .schema()
                .has_table("users")
                .await?
        );
        app.as_tenant(&a, async |school| {
            assert!(db::connection("central").is_err());
            school
                .assert_database_has("migrations", json!({"migration":"0001_users"}))
                .await;
            assert!(
                !db::default_connection()?
                    .schema()
                    .has_table("schools")
                    .await?
            );
            let user = User::factory().create().await?;
            school
                .get("/me")
                .acting_as(&user)
                .await
                .assert_ok()
                .assert_see(&user.name);
            Ok(())
        })
        .await?;
        require_central()?;
        app.as_tenant(&b, async |school| {
            school.assert_database_empty("users").await;
            Ok(())
        })
        .await
    })
    .await
}

#[tokio::test]
async fn concurrent_requests_do_not_share_overlapping_ids() -> Result<()> {
    let (app, a, b) = schools().await?;
    let request = async |owner: &TenantSnapshot, name: &str| {
        app.as_tenant(owner, async |school| {
            seed(name).await?;
            tokio::task::yield_now().await;
            school
                .get("/student")
                .await
                .assert_ok()
                .assert_see(&format!("{}/{name}", owner.tenant_id().as_str()));
            school
                .assert_database_has("students", json!({"id":1,"name":name}))
                .await;
            Ok(())
        })
        .await
    };
    tokio::try_join!(request(&a, "Ama"), request(&b, "Kofi"))?;
    assert!(current_tenant().is_err());
    Ok(())
}

#[tokio::test]
async fn refresh_rejects_stale_foreign_and_unknown_tenants() -> Result<()> {
    let (mut app, a, b) = schools().await?;
    assert!(app.tenant(&"unknown".parse()?).is_err());
    assert!(app.create_tenant_as(a.tenant_id().clone()).await.is_err());
    let escaped = app
        .as_tenant(&a, async |_| {
            seed("Ama").await?;
            assert!(app.as_tenant(&b, async |_| Ok(())).await.is_err());
            assert!(app.central(async |_| Ok(())).await.is_err());
            app.as_tenant(&a, async |_| db::default_connection()).await
        })
        .await?;
    assert!(
        escaped
            .query("SELECT * FROM students")
            .select()
            .await
            .is_err()
    );
    app.as_tenant(&b, async |_| {
        assert!(
            escaped
                .query("SELECT * FROM students")
                .select()
                .await
                .is_err()
        );
        Ok(())
    })
    .await?;
    app.refresh().await?;
    let fresh = app.create_tenant_as(a.tenant_id().clone()).await?;
    assert!(app.as_tenant(&a, async |_| Ok(())).await.is_err());
    app.as_tenant(&fresh, async |school| {
        school.assert_database_empty("students").await;
        assert!(
            escaped
                .query("SELECT * FROM students")
                .select()
                .await
                .is_err()
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn cancellation_panic_and_error_restore_scope() -> Result<()> {
    let (app, a, b) = schools().await?;
    app.central(async |_| {
        let error = app
            .as_tenant(&a, async |_| {
                Err::<(), _>(std::io::Error::other("fixture").into())
            })
            .await;
        assert!(error.is_err());
        require_central()?;
        let cancelled = tokio::time::timeout(
            std::time::Duration::from_millis(10),
            app.as_tenant(&a, async |_| std::future::pending::<Result<()>>().await),
        )
        .await;
        assert!(cancelled.is_err());
        require_central()?;
        Ok(())
    })
    .await?;
    let app = std::sync::Arc::new(app);
    let copy = app.clone();
    let panic = tokio::spawn(async move {
        copy.as_tenant(&a, async |_| -> Result<()> { panic!("fixture") })
            .await
    })
    .await;
    assert!(panic.is_err_and(|e| e.is_panic()));
    app.as_tenant(&b, async |_| seed("Kofi").await).await
}
