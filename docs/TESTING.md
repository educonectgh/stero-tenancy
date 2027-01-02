# Testing Laravel Rust applications

Enable `testing` in the application's dev-dependencies. Use the same source
as your regular Stero dependency. For a sibling checkout of this branch, add

```toml
[dev-dependencies]
stero-tenancy = { path = "../stero-tenancy", features = ["testing"] }
```

## Reuse migrations across tests

Declare the suite once in the test binary. This example uses the two
migration directories from the application. Include related tests as
modules of one integration test target so they share the same static.

```rust
mod app {
    use laravel::{Application, db};
    use std::sync::LazyLock;
    use stero_tenancy::testing::RefreshTenancy;

    db::migrations!(fn central = "database/migrations/central");
    db::migrations!(fn tenant = "database/migrations/tenant");

    pub static TENANCY: LazyLock<RefreshTenancy> = LazyLock::new(|| {
        RefreshTenancy::new(Application::configure, central(), tenant()).unwrap()
    });
}

#[laravel::test]
async fn a_school_starts_empty() -> laravel::Result<()> {
    use laravel::testing::InteractsWithDatabase;
    let app = app::TENANCY.test().await?;
    let north = app.create_tenant().await?;
    app.as_tenant(&north, async |school| {
        school.assert_database_empty("students").await;
        Ok(())
    }).await
}
```

Use your application's test-safe builder in place of `Application::configure`
for routes and providers. Call `suite.test().await?` from a Laravel test
or an ordinary async test to create its fixture.

Each suite owns a private temporary directory. Laravel builds a central
database and a database for each typed tenant ID on first use. A concurrent
test takes another numbered copy when one is busy. Keep fixture IDs stable
across tests to reuse those copies. Generated IDs start at `tenant-1` in each
test. A new process, a different suite or a new tenant ID starts a new pool
or baseline. Separate Cargo integration binaries and isolated nextest
processes cannot share this static.

Laravel wraps each database in a rollback transaction. Application
transactions use savepoints. The next test gets clean data, fresh services,
an independent issuer, key, cache and session store. A retained connection
can keep its slot busy until released. The temporary SQLite files are
removed when a local suite and its handles drop or at normal process exit
for static suites. Laravel manages its own temporary lock files.

The fixture keeps the application's base path for assets and gives Laravel's
database manager a private schema-dump lookup directory. The explicit fixture
migrations run before application boot callbacks. Avoid external side effects
in migrations and keep per-test data in factories or seeders.
For schema changes, explicit transaction control or tests requiring a real
commit boundary, use the fresh mode below.

## Fresh in-memory test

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
#[laravel::test]
async fn teachers_cannot_access_another_school() -> laravel::Result<()> {
    let app = app::TENANCY.test().await?;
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

Each fixture keeps its schema and rows across requests. Bind the fixture
with `let mut app` and call `app.refresh().await?` between scenarios to
replace central and invalidate every tenant handle. Scope exit restores
the caller even on error, panic or cancellation. Committed changes remain
visible within the test until the fixture is refreshed or dropped. A central
scope can enter a tenant. Inside a tenant, only that same tenant may nest.

## Boundaries

Use one fixture per test and synthetic data. Each Laravel application gets
a private single-connection SQLite database. This lets ordinary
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
`TENANCY_TEST_THREADS` defaults to four. Run
`TENANCY_BENCH_MODE=fresh scripts/benchmark-tenancy.sh` for the original
in-memory setup with the same scenarios, assertions and thread count.

```text
One RefreshTenancy suite per test process
    ├── Prepare each SQLite slot on first use
    ├── Each test gets a private authority and applications
    │   ├── Borrow central, North and South slots
    │   ├── Seed records and process requests
    │   └── Roll back changes and release slots
    └── Remove the suite directory at process exit
```

The 1,000 cases borrow three databases each. In 100 refresh cases the
test replaces central and recreates one school, for 3,200 leases overall.
The script counts migration runs separately. The four credential
integration tests run outside this benchmark.

Rust reports ten scenarios for each of 100 fixture pairs. Each test creates
its runtime, borrows three databases, seeds overlapping student IDs,
checks both rows and drops the fixture. Scenarios cover parallel HTTP,
authentication, central restoration, updates, deletes, escaped connections,
nesting, unknown tenants, refresh and rollback. This measures throughput
for a small schema. Larger application migrations will change the result.

The initial PR #98 run on Linux x86_64 with a Xeon Platinum 8573C, a four-CPU quota, four test
threads and Rust 1.100.1, both modes passed 1,000 cases with zero failures.

| Mode | Central builds | Tenant builds | Test time | Timed Cargo command |
|---|---:|---:|---:|---:|
| Fresh | 1,100 | 2,100 | 26.90 s | 27.31 s |
| Pooled | 5 | 9 | 18.30 s | 18.70 s |

Concurrency and refresh timing affect the counts. All 100 authentication
cases used matching teacher and student IDs across schools.
The earlier baseline before fluent requests compiled
into an empty target directory in 149.70 seconds with cached dependencies
and debug information disabled
(`CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0`).

### PR #98 review fixes, 2027-01-02

Both modes passed 1,000 individually reported cases with zero failures on
Linux x86_64, Intel Core i5-7200U, Rust 1.100.1 and four test threads.

| Mode | Central builds | Tenant builds | Test time | Timed Cargo command |
|---|---:|---:|---:|---:|
| Fresh | 1,100 | 2,100 | 24.17 s | 24.66 s |
| Pooled | 5 | 9 | 13.34 s | 14.44 s |

Cold compilation took **315.93 seconds**, measured separately with
`cargo test --locked --features testing --test tenant_testing --no-run`.
The target directory was empty, dependency sources were cached, Cargo ran
offline with four build jobs, and dev and test debug information was
disabled. The fresh run reused the compiled test binary.
