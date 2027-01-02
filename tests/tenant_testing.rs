#![cfg(feature = "testing")]
use laravel::{
    Application, Result,
    auth::{Authenticatable, Authenticated, RememberToken},
    db,
    foundation::ApplicationBuilder,
    hash::PasswordHash,
    http::StatusCode,
    model::{self, Faker, IntoCreate, create, factory, model},
    routing::Params,
    testing::{InteractsWithDatabase, MakesHttpRequests},
    time::Timestamp,
};
use serde_json::json;
use stero_tenancy::{TenantSnapshot, current_tenant, require_central, testing::TenancyTest};

db::migrations!(fn central = "tests/fixtures/testing/central");
db::migrations!(fn tenant = "tests/fixtures/testing/tenant");
db::migrations!(fn failing = "tests/fixtures/testing/failing");

#[path = "tenant_testing/credentials.rs"]
mod credentials;
#[path = "tenant_testing/reuse.rs"]
mod reuse;
#[path = "tenant_testing/workload.rs"]
mod workload;

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub school_id: String,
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
            school_id: current_tenant().unwrap().as_str().to_owned(),
            name: fake.name(),
            email: fake.email(),
            password: "fixture-password"
        })
    }
}

#[model]
pub struct Student {
    pub id: i64,
    pub name: String,
}

#[factory(Student)]
pub struct StudentFactory;

impl StudentFactory {
    fn definition(_: &mut Faker) -> impl IntoCreate<Student> {
        create!(Student {
            name: format!("pupil-{}", current_tenant().unwrap().as_str())
        })
    }
}

stero_tenancy::tenant_factories!(User, Student);

async fn show_student(
    user: Authenticated<User>,
    Params(id): Params<i64>,
) -> Result<(StatusCode, String)> {
    if user.school_id != current_tenant()?.as_str() {
        return Ok((StatusCode::FORBIDDEN, "School membership required".into()));
    }
    let name = db::default_connection()?
        .query("SELECT name FROM students WHERE id=?")
        .bind(id)
        .scalar::<String>()
        .await?;
    Ok(match name {
        Some(name) => (StatusCode::OK, name),
        None => (StatusCode::NOT_FOUND, String::new()),
    })
}

mod app {
    use super::*;
    use stero_tenancy::testing::RefreshTenancy;
    pub static TENANCY: std::sync::LazyLock<RefreshTenancy> =
        std::sync::LazyLock::new(|| RefreshTenancy::new(configure, central(), tenant()).unwrap());

    pub async fn testing() -> Result<TenancyTest> {
        TENANCY.test().await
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
                router.get("/students/{id}", show_student);
                router.get("/identity", |user: Authenticated<User>| async move {
                    format!(
                        "actor={} target={}",
                        user.school_id,
                        current_tenant().unwrap().as_str()
                    )
                });
                router.get("/me", |user: Authenticated<User>| async move {
                    user.name.clone()
                });
            });
        })
}

async fn schools() -> Result<(TenancyTest, TenantSnapshot, TenantSnapshot)> {
    with_schools(app::testing().await?).await
}

async fn with_schools(app: TenancyTest) -> Result<(TenancyTest, TenantSnapshot, TenantSnapshot)> {
    let a = app.create_tenant_as("north".parse()?).await?.snapshot();
    let b = app.create_tenant_as("south".parse()?).await?.snapshot();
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

#[laravel::test]
async fn teachers_cannot_access_another_school() -> Result<()> {
    let app = app::TENANCY.test().await?;
    let north = app.create_tenant().await?;
    let south = app.create_tenant().await?;
    let teacher = north.factory::<User>().create().await?;
    let student = south.factory::<Student>().create().await?;

    app.acting_as(&teacher)
        .on_tenant(&south)
        .get(&format!("/students/{}", student.id))
        .await
        .assert_forbidden();
    Ok(())
}

#[tokio::test]
async fn colliding_teacher_and_student_ids_are_isolated_in_both_directions() -> Result<()> {
    let app = app::testing().await?;
    let (north, south) = tokio::try_join!(app.create_tenant(), app.create_tenant())?;
    let (a, b) = tokio::try_join!(
        north.factory::<User>().create(),
        south.factory::<User>().create()
    )?;
    let (one, two) = tokio::try_join!(
        north.factory::<Student>().create(),
        south.factory::<Student>().create()
    )?;
    assert_eq!((a.id, b.id, one.id, two.id), (1, 1, 1, 1));
    assert_ne!(a.school_id, b.school_id);
    assert_ne!(one.name, two.name);

    let (aa, ab, ba, bb) = tokio::join!(
        app.acting_as(&a).on_tenant(&north).get("/students/1"),
        app.acting_as(&a).on_tenant(&south).get("/students/1"),
        app.acting_as(&b).on_tenant(&north).get("/students/1"),
        app.acting_as(&b).on_tenant(&south).get("/students/1"),
    );
    aa.assert_ok()
        .assert_see(&one.name)
        .assert_dont_see(&two.name);
    bb.assert_ok()
        .assert_see(&two.name)
        .assert_dont_see(&one.name);
    for response in [ab, ba] {
        response
            .assert_forbidden()
            .assert_see("School membership required")
            .assert_dont_see(&one.name)
            .assert_dont_see(&two.name);
    }
    // This endpoint intentionally lacks the membership check. A synthetic
    // denial or a lookup of user 1 in the destination would mask a real bug.
    app.acting_as(&a)
        .on_tenant(&south)
        .get("/identity")
        .await
        .assert_ok()
        .assert_see(&format!("actor={} target={}", a.school_id, b.school_id));
    app.acting_as(&a)
        .on_tenant(&north)
        .get("/students/2")
        .await
        .assert_not_found();
    assert!(current_tenant().is_err());
    Ok(())
}

#[tokio::test]
async fn stale_and_foreign_credentials_fail_before_http_dispatch() -> Result<()> {
    let mut app = app::testing().await?;
    let first = app.create_tenant().await?;
    let old_actor = first.factory::<User>().create().await?;
    let old_target = first.snapshot();
    app.refresh().await?;
    let fresh = app.create_tenant().await?;
    let actor = fresh.factory::<User>().create().await?;
    let other = app::testing().await?;
    let foreign = other.create_tenant().await?;
    let outsider = foreign.factory::<User>().create().await?;
    for stale in [&old_actor, &outsider] {
        assert_eq!(stale.id, actor.id);
        assert_eq!(stale.school_id, actor.school_id);
        assert!(
            app.acting_as(stale)
                .on_tenant(&fresh)
                .try_get("/identity")
                .await
                .is_err()
        );
    }
    for invalid in [&old_target, &*foreign] {
        assert!(
            app.acting_as(&actor)
                .on_tenant(invalid)
                .try_get("/identity")
                .await
                .is_err()
        );
    }
    app.acting_as(&actor)
        .on_tenant(&fresh)
        .get("/identity")
        .await
        .assert_ok();
    Ok(())
}

#[tokio::test]
async fn failed_migration_releases_the_fixture_id() -> Result<()> {
    let app = TenancyTest::new(configure, central(), failing()).await?;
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
