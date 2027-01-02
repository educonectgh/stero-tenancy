# Testing Laravel Rust applications

Enable `testing` in the application's dev-dependencies. Use the same source
as your regular Stero dependency. For a sibling checkout of this branch, add

```toml
[dev-dependencies]
stero-tenancy = { path = "../stero-tenancy", features = ["testing"] }
```

## First test

Paste this into a Laravel Rust 0.7 integration test with Tokio test macros.
The two empty migration sets give you a blank central database and a blank
database for each new tenant.

```rust
use laravel::{Application, Result, db, testing::InteractsWithDatabase};
use stero_tenancy::{current_tenant, testing::TenancyTest};

#[tokio::test]
async fn my_first_school() -> Result<()> {
    let app = TenancyTest::new(
        Application::configure, Default::default(), Default::default(),
    ).await?;
    let school = app.create_tenant().await?;
    app.as_tenant(&school, async |_| {
        assert_eq!(&current_tenant()?, school.tenant_id());
        Ok(())
    }).await?;
    assert!(current_tenant().is_err());
    Ok(())
}
```

## Two schools, one student ID

Append this test to the same file. The inline table keeps the example
self-contained. In an application, put the table in a tenant migration.

```rust
#[tokio::test]
async fn schools_keep_separate_students() -> Result<()> {
    let app = TenancyTest::new(
        Application::configure, Default::default(), Default::default(),
    ).await?;
    let north = app.create_tenant_as("north".parse()?).await?;
    let south = app.create_tenant_as("south".parse()?).await?;
    for (school, name) in [(&north, "Ama"), (&south, "Kofi")] {
        app.as_tenant(school, async |_| {
            let db = db::default_connection()?;
            db.query("CREATE TABLE students (id INTEGER PRIMARY KEY, name TEXT)")
                .statement().await?;
            db.query("INSERT INTO students VALUES (1, ?)").bind(name).statement().await?;
            Ok(())
        }).await?;
    }
    app.central(async |_| {
        for (school, name) in [(&north, "Ama"), (&south, "Kofi")] {
            app.as_tenant(school, async |tenant| {
                tenant.assert_database_has("students", serde_json::json!({
                    "id": 1, "name": name
                })).await;
                Ok(())
            }).await?;
            stero_tenancy::require_central()?;
        }
        assert!(!db::default_connection()?.schema().has_table("students").await?);
        Ok(())
    }).await
}
```

## A teacher visiting another school

Choose the authenticated user and the destination independently. This test
assumes the application's student route checks school membership and
returns 403 for a teacher from another school. Both schools have a user
and a student with the same local IDs.

```rust
#[tokio::test]
async fn teachers_cannot_access_another_school() -> laravel::Result<()> {
    let app = app::testing().await?;
    let north = app.create_tenant().await?;
    let south = app.create_tenant().await?;

    let teacher = north.factory::<User>().create().await?;
    let peer = south.factory::<User>().create().await?;
    let local = north.factory::<Student>().create().await?;
    let student = south.factory::<Student>().create().await?;
    assert_eq!(teacher.id, peer.id);
    assert_eq!(local.id, student.id);

    let path = format!("/students/{}", student.id);
    app.acting_as(&peer).on_tenant(&south).get(&path).await.assert_ok();
    app.acting_as(&teacher).on_tenant(&south).get(&path).await.assert_forbidden();
    Ok(())
}
```

Set up the following once. In the crate that defines your models, register
their Laravel factories in a test-only module. Laravel Rust 0.7 generates
an inherent `factory()` method on each model, so the macro supplies the
shared trait used by `factory::<User>()`. For a separate integration-test
crate, enable this registration in the model crate via a test-support
feature. Rust requires the trait implementation to live with the model.

```rust
stero_tenancy::tenant_factories!(User, Student);
```

Define `app::testing()` in your application's test support module using
your existing builder and migration functions.

```rust
pub async fn testing() -> laravel::Result<stero_tenancy::testing::TenancyTest> {
    stero_tenancy::testing::TenancyTest::new(
        configure, central_files(), school_files(),
    ).await
}
```

The factory runs inside its school. Give the teacher a real membership
in your fixture, for example by setting `school_id` from `current_tenant()`.
The [executable test](../tests/tenant_testing.rs) compares that field with
the destination before reading any student. It checks both directions.

`acting_as` passes the original user to Laravel without looking up that
ID in the destination database. The route decides whether to allow access.
An unprotected route can still return 200. The helper selects the target
directly and skips session login, token validation and hostname resolution.
Test those flows separately. Use `try_get` to inspect fixture errors such
as a user from another test or a previous refresh. Ordinary `get` fails
the test on these errors so they cannot satisfy `assert_forbidden()`.

## Real credentials and hostname resolution

Run the [HTTP integration tests](../tests/tenant_testing/credentials.rs)
with `cargo test --locked --features testing --test tenant_testing credentials::`.
Each school has user 1, student 1 and a personal access token with row ID 1.

```text
Laravel HTTP client sends Host and a cookie or bearer token
    │
    ▼
Stero ingress checks the host and looks up the tenant
    ├── unknown, central or conflicting hint → 404
    └── recognized school → dispatch to that school's Laravel router
                              ├── invalid or foreign credential → 401
                              └── authenticated → check membership → read student
```

The fixture collects the two application routers, then consumes the test
world with `into_ingress`. That gives the gateway the same authority that
guards each database. The test directory contains two static host bindings.
The gateway declares the literal path `/students/1` because a placeholder at
that layer is a tenant hint. Laravel binds the student ID on the inner route.

The web test submits a password with `Auth::attempt` on the server and
replays the response cookies on both hosts. The API test issues Laravel
personal access tokens and sends them in the Authorization header. Both
schools stay signed in during cross-school checks. Logging out or revoking
the North token leaves South's credential usable.

These requests run in process. Each school has its own application key,
memory session store and SQLite database. Deployments sharing keys or
session stores need separate coverage. DNS, TLS, proxy behavior and browser
cookie rules are outside this fixture.

## Existing routes, factories and seed data

Supply a fresh test-safe application builder with your routes and providers.
Declare the two migration directories separately. For example, a host with a
School factory, User factory and authenticated profile route can use

```rust
use laravel::testing::MakesHttpRequests;
use stero_tenancy::TenantId;

db::migrations!(fn central_files = "database/migrations/central");
db::migrations!(fn school_files = "database/migrations/tenant");

let app = TenancyTest::new(app::configure, central_files(), school_files()).await?;
let id = app.central(async |central| {
    let school = School::factory().create().await?;
    central.assert_database_count("schools", 1).await;
    Ok(TenantId::from_key(&school.id)?)
}).await?;
let school = app.create_tenant_as(id).await?;
app.as_tenant(&school, async |tenant| {
    let user = User::factory().create().await?;
    tenant.get("/me").acting_as(&user).await.assert_ok().assert_see(&user.name);
    Ok(())
}).await?;
```

Run your seeder inside the same closure before making requests. The
[executable fixture](../tests/tenant_testing.rs) includes the factory, route,
seed function and migration directories. Run it from this checkout with
`cargo test --locked --features testing --test tenant_testing -- --skip workload::`.

Each database runs its explicit migrations once and keeps its schema and
rows across requests. Bind the fixture with `let mut app` and call
`app.refresh().await?` between scenarios to
rebuild central and invalidate every tenant handle. Dropping the fixture
releases its applications. Scope exit restores the caller even on error,
panic or cancellation. It does not roll back committed writes. A central
scope can enter a tenant. Inside a tenant, only that same tenant may nest.

## Boundaries

Use one fixture per test and synthetic data. Each Laravel application gets
a private single-connection SQLite database in memory. This lets ordinary
models and HTTP handlers use Laravel's default connection. The low-level
SQLite catalog alone cannot bind that connection for Laravel factories.
Query and transaction hooks check the current scope. Keep raw driver
objects inside the closure. Use a single transaction handle for all
queries inside a transaction.

The helper replaces Laravel's environment source and database map. Pass a
plain builder without `for_testing` or `refresh_database`. Explicit builder
overrides, custom providers and migrations are trusted code and can still
open external services themselves. Use test doubles for those services.
The fluent client selects a tenant directly. Use the HTTP fixture above
for hostname resolution. Test production grants, registry admission,
SQL dialects, locking, replication and recovery with
their dedicated integration suites. On a lab machine with the pinned
Podman images and offline Cargo cache, opt into the disposable PostgreSQL,
MySQL and MariaDB admission matrix with `bash tests/support/native_admission.sh`.

## Measuring 1,000 cases

Run `scripts/benchmark-tenancy.sh` on Linux with GNU timeout. For a cold
compile, set `CARGO_TARGET_DIR` to a fresh directory. The script times
compilation separately and enforces 600 seconds for the test command.
`TENANCY_TEST_THREADS` defaults to four.

```text
Each benchmark case
    ├── Create a private authority and migrate central in memory
    ├── Create North and South and migrate each database
    ├── Seed records and reuse databases across requests
    └── Drop applications and release databases
```

The 1,000 cases start with 3,000 fresh databases. In 100 refresh cases
the test rebuilds central and recreates one school, for 3,200 database
setups overall. The three credential integration tests run separately.

Rust reports ten scenarios for each of 100 fixture pairs. Each test creates
its runtime, migrates three databases, seeds overlapping student IDs,
checks both rows and drops the fixture. Scenarios cover parallel HTTP,
authentication, central restoration, updates, deletes, escaped connections,
nesting, unknown tenants, refresh and rollback. This measures throughput
for a small schema. Larger application migrations will change the result.

On Linux x86_64 with a Xeon Platinum 8573C, a four-CPU quota, four test
threads and Rust 1.100.1, all 1,000 cases passed with zero failures in
28.41 seconds. The timed Cargo command took 28.79 seconds including build
checks. All 100 authentication cases used matching teacher and student
IDs across schools. The earlier baseline before fluent requests compiled
into an empty target directory in 149.70 seconds with cached dependencies
and debug information disabled
(`CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0`).
