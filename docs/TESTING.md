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
    let mut app = TenancyTest::new(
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
    let mut app = TenancyTest::new(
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

## Existing routes, factories and seed data

Supply a fresh test-safe application builder with your routes and providers.
Declare the two migration directories separately. For example, a host with a
School factory, User factory and authenticated profile route can use

```rust
use laravel::testing::MakesHttpRequests;
use stero_tenancy::TenantId;

db::migrations!(fn central_files = "database/migrations/central");
db::migrations!(fn school_files = "database/migrations/tenant");

let mut app = TenancyTest::new(app::configure, central_files(), school_files()).await?;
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
rows across requests. Call `app.refresh().await?` between scenarios to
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
The fixture selects a tenant directly. Test real host resolution, grants,
registry admission, SQL dialects, locking, replication and recovery with
their dedicated integration suites. On a lab machine with the pinned
Podman images and offline Cargo cache, opt into the disposable PostgreSQL,
MySQL and MariaDB admission matrix with `bash tests/support/native_admission.sh`.

## Measuring 1,000 cases

Run `scripts/benchmark-tenancy.sh` on Linux with GNU timeout. For a cold
compile, set `CARGO_TARGET_DIR` to a fresh directory. The script times
compilation separately and enforces 600 seconds for the test command.
`TENANCY_TEST_THREADS` defaults to four.

Rust reports ten scenarios for each of 100 fixture pairs. Each test creates
its runtime, migrates three databases, seeds overlapping student IDs,
checks both rows and drops the fixture. Scenarios cover parallel HTTP,
authentication, central restoration, updates, deletes, escaped connections,
nesting, unknown tenants, refresh and rollback. This measures throughput
for a small schema. Larger application migrations will change the result.

On Linux x86_64 with a Xeon Platinum 8573C, a four-CPU quota, four test
threads and Rust 1.100.1, all 1,000 cases passed with zero failures in
12.27 seconds. The timed Cargo command took 17.71 seconds including build
checks. Compiling into an empty target directory took a separate 149.70
seconds with cached dependencies and debug information disabled
(`CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0`).
