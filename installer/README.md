# Publish the tenancy application integration

Follow the [tenant command quickstart](../docs/TENANT_COMMANDS.md) after installation.
If a previous `database/tenant_migrations/` directory exists, stop and
reconcile the files and each tenant's migration history before publishing.

New applications receive a unified [TenancyConfig](../docs/TENANCY_CONFIG.md)
and a configured provider. The installer also publishes `src/models/tenant.rs`,
`src/models/domain.rs`, `src/routes/tenant.rs`, five native central schema
templates in `database/migrations/`, and an empty
`database/migrations/tenant/` directory. Model and route modules are wired in
the supported entry point; the route is not implicitly mounted. With the
standard Laravel 0.7.0 `migrations!` registration, ordinary `migrate` discovers
the central files, not the tenant subdirectory. Neither publishing nor provider
boot executes database changes or initializes the registry.

Existing customized config/provider/model/route files are retained;
existing migration files are preserved, but conflicting executable migration
content is reported before any source publication.
An older generated provider can continue operating in legacy mode. Upgrade
its config and provider together using the new templates; never silently replace
explicit authorization or register an additional provider.

Run the standalone command from this checkout. The installer builds independently
of the host, so it works before the host has any tenancy commands or config.

Use a Laravel for Rust 0.7.0 application with a direct `rust-tenancy-lab`
dependency that provides `TenancyConfig`. Keep the default features or
enable `sqlite` (also enabled by `postgres`). For a new host, add the dependency
once and let Cargo update the host lockfile.

```sh
host=/absolute/path/to/host
cargo add --manifest-path "$host/Cargo.toml" --path "$PWD"
cargo run --locked --manifest-path installer/Cargo.toml -- tenancy:install "$host"
(cd "$host" && cargo run --locked -- list)
```

If the host already has the dependency, skip `cargo add`. Alternatively,
`cargo install --locked --path installer` provides the `rust-tenancy` binary.
From the host directory, run `rust-tenancy tenancy:install`.

## What changes

The installer reads Cargo metadata and edits the returned
`Application::configure()` chain in the [Laravel skeleton's src/app.rs](https://github.com/laravel/rust/blob/0.x/src/app.rs).
For a single-file host without `src/app.rs`, it looks in `src/main.rs`.
It generates an application-owned `src/providers/tenant_service_provider.rs`
and registers its `TenantServiceProvider` through `with_providers`. The
local provider registers `ConfiguredTenancyProvider` with Laravel's
native nested-provider hook. Developers can add application-specific
config, registration, and boot hooks to the local provider. The installer
declares a module pointing to `src/config/tenancy.rs`, and loads its
`configure` function through `with_config`. Other builder calls stay in place.

Expect `tenancy:install`, `tenancy:fleet` and `tenancy:run` in the command
list. The [generated config](templates/tenancy.rs) starts with UUIDv7 and
dedicated SQLite, empty tenant/permission lists, and no selected extensions.
Follow the [configuration guide](../docs/TENANCY_CONFIG.md)
to authorize specific commands. The standalone installer never boots the
application or performs database operations. The host's own
`cargo run --locked -- tenancy:install` is the separate, explicit central
schema command.

## Run the central registry migrations

On a fresh, explicitly selected central database, inspect the published files
and run Laravel's ordinary `migrate --database central` (substitute your
configured central connection name). Do not run this migration set on tenant
databases. The standard application already registers
`laravel::db::migrations!(fn migrations = "database/migrations")` and passes
`migrations()` to `with_migrations`; a custom/minimal host must do so itself.
Ensure its `build.rs` watches `database/migrations` so new files are discovered
on rebuild. Tenant files need their own explicit migration registration and
authorized tenant lifecycle execution. The central files create `tenancy_meta`,
`tenants`, `domains`, and the staged lease, fleet and receipt tables. They do not create `tenancy_fields`, mint a store
ID, or change the selected durable authority.

**Do not modify `tenancy_meta`.** This visible table is mandatory, and it is
owned by the tenancy package. Do not edit its published migration, add an
application model for it, seed it, write to it, rename it, or remove it.
Restrict access to the dedicated registry identity; authorized operators may
inspect read-only. The package rejects detectable metadata corruption; see
the [metadata integrity and recovery contract](../docs/NATIVE_CENTRAL_REGISTRY.md#required-package-owned-metadata--do-not-edit).

## Existing installs

The installer refuses the old `database/tenancy_migrations/` or
`database/tenant_migrations/` directories, or conflicting files at the new
central paths (including relocated old generated files). It cannot inspect a
host's databases or migration ledger. Preserve the original files, inspect
`migrate:status` and schema on every affected central target, and coordinate
with the application owner before retrying:

- If the old central migrations have **never** run anywhere, archive their
  sources outside the registered path, move tenant migrations individually
  into `database/migrations/tenant/` without changing filenames, remove the
  obsolete empty directories, then publish the new templates. Preserve any
  custom application edits for review.
- If any migration has run or its status is uncertain, stop. Do not rename an
  applied migration file, edit the ledger, drop tables, copy records into a
  second store, or run `migrate:fresh`. Retain the original migration
  identities and use a reviewed forward migration (see the
  [native registry guide](../docs/NATIVE_CENTRAL_REGISTRY.md)).
  Existing application config/provider files do not require republishing.

If earlier directories are no longer present but old tables exist, the
generated migrations reject collisions before creating registry tables.
MySQL/MariaDB DDL can commit in stages; an interrupted first migration is an
explicit conflict to reconcile, not an automatic retry or adoption.

## Secure initialization

After the five central migrations, use the existing [protected administrative
procedure](../docs/NATIVE_CENTRAL_REGISTRY.md#protected-startup-and-writes)
on a fresh, isolated central database. The operator verifies the complete
target inventory, provisions protected storage outside the database and
explicitly initializes under an authorized central grant. Reopen on subsequent
starts. Never retry initialization to repair an open failure. The
[compiled fixture](tests/support/published.rs) exercises this sequence with
synthetic data. Keep the administrative integration out of provider boot.
Automatic durable activation awaits Phase 7.

## Enable central schema installation

The separate in-app `tenancy:install` command manages the `tenancy_fields`
schema. Skip it unless that schema is needed. It cannot initialize the
registry. To authorize it, make `tenancy` mutable and edit
`tenancy.installation` before `config.set(tenancy)`. The allowlist starts empty.
Move any previous standalone `CentralTenancy` settings here as a unit.
Two populated sections fail boot. Reinstall preserves customized files.

If Laravel already configures the desired central database, including with
`DB_CONNECTION` and `DATABASE_URL`, do not duplicate its connection:

```rust
tenancy.installation.install_uids = vec![1000]; // substitute the approved operator UID
```

Set `tenancy.database.central_connection` when the central database is not
Laravel's configured default. Optionally set `central_adapter` to validate its
engine, independently of tenant storage. No active tenant connection is used.

For a separate restricted migration login, enable the package's `postgres` feature and put this inside
`src/config/tenancy.rs`'s config callback (with `env: &Env`). Replace
the database, login and UID with your own explicitly authorized values:

```rust
use laravel::config::database::{ConnectionConfig, PostgresOptions, SslMode};
tenancy.installation.connection = Some({
    let password = env.get::<String>("CENTRAL_INSTALL_PASSWORD")
        .expect("configure the central migration password");
    ConnectionConfig::postgres(PostgresOptions::new()
        .host("central.example.test")
        .database("application_central")
        .username("central_migrations")
        .password(password)
        .ssl_mode(SslMode::VerifyFull))
});
tenancy.installation.install_uids = vec![1000];
```

Use `id -u` as the trusted operator to determine the correct numeric UID,
then explicitly add that UID in protected configuration. Do not automatically
authorize the current caller. Use a restricted central migration login with
permission to own and alter the protected table in PostgreSQL's public
schema. Keep passwords in the protected environment and deploy with verified
TLS. The same section accepts typed `ConnectionConfig::mysql(MySqlOptions)`
or `ConnectionConfig::mariadb(MySqlOptions)` with the `mysql` feature, and
`ConnectionConfig::sqlite(SqliteOptions::new().filename("/absolute/central.sqlite"))`
with the default SQLite feature. The database/file must already exist.
Never configure a tenant database as the central database or add
connection-routing overrides or startup SQL. URL-backed central sources must
use the supported options described in the configuration guide and verified
TLS (explicit disable is allowed only for loopback fixtures). Central and configured
tenant database names must be distinct within a server-driver family, and
SQLite central and tenant files must be physically distinct. Protect the
configuration, file paths and environment from untrusted callers.

Run from the application directory:

```sh
cargo run --locked -- tenancy:install
```

The command checks the real and effective Unix UID, rejects an existing
scope or invalid connection, verifies the connected database/account,
locks package schema installation and uses Laravel's native transaction
and schema builder for the two protected-field migrations. It does not
run the application's entire registered migration set, which may contain
tenant migrations. Existing V1 data is retained, V2 installs are no-ops,
and an unexpected layout is rejected. Run offline without independent
schema writers. The MySQL or MariaDB installation account needs a direct
database-wide or global `TRIGGER` grant to verify trigger metadata before DDL.
For a pending schema migration it additionally checks direct CREATE, ALTER and
INSERT privileges before the first DDL. When MySQL enables partial revokes,
use explicit database grants because global grants can hide restrictions.
PostgreSQL checks public schema USAGE, CREATE for a missing table, and
ownership rights for a pending ALTER. A current schema needs no ownership. A
central-only PostgreSQL installer does not need CREATEDB. SQLite requires
effective read/write file access and write/search directory access.
PostgreSQL and SQLite use transactional DDL; MySQL and
MariaDB can implicitly commit, so inspect the schema after interruption
before retrying. Keep a separately authorized manual migration role for
unrelated application schema. Selecting a configured Laravel default does not
create the central registry or provision tenant databases.

Applications with a custom `CentralSchema` adapter can still use
`.with_schema(verifier, store)` instead. Leave the central config disabled
when doing so; configuring both is rejected.

If the host command reports missing tenancy authority or a missing central
schema adapter, publishing succeeded but **installation authority was not
configured**. Register one authorized central schema implementation (the
application provider's `ConfiguredTenancyProvider::with_schema` integration, or the separately
reviewed configured central schema path). Verify operator authorization and
central database privileges instead of granting blanket database access. If
the operation failed or is unconfirmed, inspect the schema before retrying.
The named central connection and its independent `central_adapter` are
configuration policy only; neither grants permission to modify the database.

## Retries and limitations

Run against a trusted checkout with no concurrent edits. The installer recognizes
its own registration after formatting. It keeps existing provider and config files and
expects a visible `pub fn configure(config: &mut Config, env: &Env)` entry point.
Use Laravel's `Config` and `Env` types directly or import them by name from
`laravel::config` so the installer can check the signature before editing.
It stages each update in the destination directory. If writing the builder
fails after the config was created, fix the reported path and retry.
The installer leaves the host manifest and lockfile alone. On previously
installed hosts it replaces only the recognized installer-generated
direct provider expression. Custom or ambiguous direct registrations
(including a custom schema binding) require manual migration; it reports
a conflict before changing files.

Source layouts that construct the builder in a variable, a macro or a custom
factory are unsupported. Use direct provider and config registrations in the
returned chain. The installer cannot resolve arbitrary aliases or registrations
hidden in other functions. It recognizes a direct tenancy config callback
when its module points to `config/tenancy.rs` with `#[path]`. If it cannot
identify the file for an existing tenancy callback, it reports the ambiguity.
It rejects duplicate recognized registrations,
unparseable source and symlinks at managed paths.

Run `cargo test --locked --manifest-path installer/Cargo.toml` from the
package root. The tests create a disposable Laravel 0.7.0 application, build
it with a locked dependency graph, and run the real CLI before and after a
config edit and reinstall.

For central-install acceptance, run the default SQLite fixture and the
server fixtures on freshly provisioned disposable servers only:

```sh
cargo test --locked --test configured_install
TENANCY_POSTGRES_PORT=<fixture-port> cargo test --locked --features postgres \
  --test configured_install configured_postgres_install -- --ignored
TENANCY_POSTGRES_PORT=<fixture-port> cargo test --locked --manifest-path installer/Cargo.toml \
  freshly_scaffolded_postgres_app_installs_central_schema_from_config -- --ignored
TENANCY_MYSQL_PORT=<fixture-port> TENANCY_MYSQL_FLAVOR=mysql cargo test --locked \
  --features mysql --test configured_install configured_mysql_install -- --ignored
TENANCY_MYSQL_PORT=<fixture-port> TENANCY_MYSQL_FLAVOR=mariadb cargo test --locked \
  --features mysql --test configured_install configured_mysql_install -- --ignored
```

Use a disposable loopback fixture with the existing synthetic admin password
and a fresh server for each dialect. The PostgreSQL scaffold test requires
`psql`. Never point these tests at real databases.
