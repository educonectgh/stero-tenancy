# Stero Tenancy installer

The `installer` feature of the `stero-tenancy` package enables the
`stero-tenancy` command. Application dependencies can leave it disabled.

You may use the installer under either the [MIT License](../LICENSE-MIT) or the
[Apache License 2.0](../LICENSE-APACHE), at your option.

Follow the [tenant command quickstart](../docs/TENANT_COMMANDS.md) after installation.
If a previous `database/tenant_migrations/` directory exists, stop and
reconcile the files and each tenant's migration history before publishing.

New applications receive a unified [TenancyConfig](../docs/TENANCY_CONFIG.md)
in `src/config/tenancy.rs` and the existing application-owned
`src/providers/tenant_service_provider.rs`. Guided and Quick installs keep
settings in the config and service bindings in the provider's inline `setup`
module. The installer also publishes `src/models/tenant.rs`,
`src/models/domain.rs`, `src/routes/tenant.rs`, three native central schema
templates in `database/migrations/`, and scaffold auth migrations in the
configured tenant directory, `database/migrations/tenant/` by default.
Model and route modules are wired in
the supported entry point; the route is not implicitly mounted. With the
standard Laravel Rust `migrations!` registration, ordinary `migrate` discovers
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

Use an application on the Laravel Rust release pinned in [Cargo.toml](../Cargo.toml)
with a direct `stero-tenancy`
dependency that provides `TenancyConfig`. Keep the default features for
SQLite, or set `default-features = false` and enable `postgres` or `mysql` for a
server-only host. Guided and Quick mode select features for the detected engine.
The built-in queue uses a separate SQLite transport, so selecting it also enables
SQLite support. For a new host, add the
dependency once and let Cargo update the host lockfile.

```sh
host=/absolute/path/to/host
cargo add --manifest-path "$host/Cargo.toml" --path "$PWD"
cargo run --locked --features installer --bin stero-tenancy -- tenancy:install "$host"
(cd "$host" && cargo run --locked -- list)
```

If the host already has the dependency, skip `cargo add`. Alternatively,
`cargo install --locked --path . --features installer` provides the `stero-tenancy` binary.
From the host directory, run `stero-tenancy tenancy:install`.

## Choose the application policy

In a terminal, choose Guided installation or Quick installation. The wizard
uses Laravel Rust's native console prompts for menus, text input and service
selection. Review the settings and affected files before publishing, or
press Ctrl+C to cancel. A dry
run writes nothing. The wizard never requests a database password.

1. Configure Laravel's central connection first. Discovery checks the process
   environment and the application's `.env` for `DB_CONNECTION` and
   `DATABASE_URL`. A known driver skips the database question. Resolve
   conflicting sources first. For dynamic or named connections, confirm
   the real engine. Laravel checks it at boot.
2. The wizard uses one engine per application. Advanced applications can still
   set the central and tenant adapters independently in Rust configuration.
   SQLite gets a separate file per tenant.
   MySQL and MariaDB use dedicated databases. PostgreSQL defaults to a
   dedicated database and offers separate schemas. There is no shared-table
   choice. Schema mode registers a `TenantSchemas` factory. After enrollment,
   call its `open` method with the protected manager and approved tenant ID,
   connection name, PostgreSQL options and schema tuples. Use a separate
   restricted role per tenant. Existing providers must explicitly call
   `setup::schema_provider` for that mode.
3. Choose UUID v7 (default), UUID v4, ULID, random string, random hex,
   application-assigned or custom IDs. The installer sets the format in
   `Tenant::id_generation()` in `src/models/tenant.rs`. UUIDs have 36 characters
   with hyphens and ULIDs have 26. Both model keys use `String`. Use `--tenant-model` and `--domain-model` with paths under
   `crate::` to bind existing types. A custom generator can use the working
   example in `src/generators/tenant_id_generator.rs` with a configurable
   prefix and random suffix. Alternatively, supply a zero-argument factory
   returning your `Arc<dyn TenantIdGenerator + Send + Sync>`. Return text IDs
   of at most 36 characters including any prefix (18 random bytes for hex).
4. Domain or subdomain is the default. Verify ownership before calling
   `setup::bind_verified_domains` with one primary hostname followed by
   aliases. Use `setup::primary_host` for outbound links. Register full DNS
   names, including subdomains. Keep reserved and central names separate.
   Path, header and query modes require a separate entry host and independent
   membership checks. The native directory supports IDs for these methods.
   Other columns and advanced resolution need application code.
5. Cache, filesystem, sessions and queue are preselected when detected in
   Laravel settings or configuration files. Customize or opt out as needed.
   Choose immediate, background or manual provisioning. Background requires
   the queue. Choose retirement, retirement with a retention review, or an
   application handler. Retirement preserves the data. Pre-provisioned
   allocations stay in advanced configuration.
6. Select coding assistants or defer skills. Confirm the proposed changes.

The following are alternative examples for fresh applications.

```sh
stero-tenancy tenancy:install --quick --dry-run
stero-tenancy tenancy:install --non-interactive --yes --central central.test \
  --id custom --prefix EDU- --length 16 --agents codex,claude
stero-tenancy tenancy:install --non-interactive --yes --id custom \
  --factory crate::ids::generator --key text --services none
stero-tenancy tenancy:install --help
```

For scripts, use `--non-interactive` and either `--yes` or `--dry-run`.
If discovery is inconclusive use `--driver sqlite|postgres|mysql|mariadb`.
A bare invocation without a terminal retains the minimal template for the
enabled database feature when no driver is detected. New confirmed installs can add
missing driver features to the direct dependency. Cargo may update the
lockfile. Configure workspace dependencies at the workspace level.
If publication is interrupted, rerun the same command. The pending record
keeps the approved choices until source publication completes.

## Bind the selected services

On a fresh Linux application, the generated provider registers the selected
cache, filesystem, sessions and queue factories. Listing commands and booting
the application do not open the registry. Each resource initializes independently
after enrollment. Resolve the handles you plan to use during trusted startup,
before entering tenant execution, so initialization can access central scope.
Cache works without extra
inputs. Supply the other trusted inputs in `service_inputs()` in
`src/providers/tenant_service_provider.rs` (the `tenancy_provider::setup`
module). Missing inputs leave those services unavailable.

| Selection | Application supplies |
| --- | --- |
| Filesystem | A private disk root in `ServiceInputs.disk` |
| Sessions | A dedicated encrypter and lifetime in `session`, plus live membership middleware |
| Queue | `QueueInputs` with a separate private SQLite transport file, keys and an approved handler registration function |

The queue connection is named `tenant`. An incompatible existing connection
blocks boot. Laravel's default queue remains unchanged. Keep central jobs
separate and use the tenant connection explicitly for tenant workers.
Use `Store`, `Arc<Disk>`, `Arc<Sessions>` and `Arc<IdQueue>` only in
authorized scopes. Cache and session state are process-local. Raw Laravel
helpers stay central. Additional selections need application extensions.

For retention reviews, make the scheduler idempotent by tombstone revision.
If scheduling fails after retirement, retry the helper with the original
revision to resume scheduling for the same tombstone.

For HTTP hosts that already open the protected registry explicitly, use
`setup::services` in the async composition step as the single provider.
Pass the same trusted inputs there. Do not also register the default provider.
Use `setup::http` with approved paths, a live membership policy and strict
routing. Wire `setup::provision` and `setup::retire` to authorized handlers.
The [fresh app test](tests/support/application.rs) demonstrates the bindings
with synthetic inputs. Never reuse its membership header or fixture keys.

## Generate offline AI skills

The wizard records non-secret choices and file digests in
`.tenancy/installation.json`. Shared skills go in `.agents/skills`,
Claude skills in `.claude/skills`, and the application reference in
`docs/tenancy/application.md`. Existing instruction files stay untouched.
Literal provider extensions and custom generators get dedicated skills.
For `crate::ids::generator` the installer checks `src/ids.rs` and
`src/ids/mod.rs` for the factory and tracks the implementation digest.
For re-exports or ambiguous layouts, pass `--extension id-factory=src/ids.rs`
with the actual implementation path. A missing mapping blocks generation
before files are written. Supply other implementation files explicitly.

```sh
stero-tenancy tenancy:skills --list
stero-tenancy tenancy:skills --agents codex,claude --extension payments=src/payments.rs --dry-run
stero-tenancy tenancy:skills --agents codex,claude --extension payments=src/payments.rs --update
stero-tenancy tenancy:skills --check
```

Check mode reports drift. Review the current application before updating.
The saved choices describe installation. The actual Rust configuration
takes precedence. Updates preserve manually edited guidance and leave
obsolete skills for manual review. Generation requires no network or model.

Every generated skill refers missing behavior to `tenancy-feedback`. The
agent verifies the installed version, configuration and public API, checks
for duplicate issues and offers a sanitized draft. It shows the repository,
title and body and asks for explicit developer approval before posting.
Without access or approval it leaves a copyable draft. The installer never
sends project data or opens GitHub issues.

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

Use `tenancy:install` for enrollment. Use `tenancy:list`, `tenancy:migrate`,
`tenancy:seed`, `tenancy:fresh` and `tenancy:run` for authorized tenant work.
See [command compatibility and recovery](../docs/TENANT_COMMANDS.md#compatibility-and-recovery)
for older scripts and the restrictions on fresh operations.
The [base config](../templates/tenancy.rs) is specialized for the selected
engine and ID policy. Operator permissions start empty.
Follow the [configuration guide](../docs/TENANCY_CONFIG.md)
to authorize specific commands. The standalone installer never boots the
target application or performs database operations. The host's own
`cargo run --locked -- tenancy:install` is the separate, explicit central
schema command.

The installer copies the pinned Laravel Rust scaffold's users migration and
its sessions migration when present.
The central originals stay in place. Set `TENANCY_COPY_AUTH=false` in .env for
central-only authentication. Set `TENANCY_MIGRATIONS_PATH=database/schools` for
a different destination and use that same literal in your tenant migrations!
registration. Publication stops on edited copies. Review each database history
before changing paths or introducing auth migrations to existing tenants.

## Scaffold a tenant migration

Run `cargo run -- tenancy:make-migration create_students_table --model` and
register the new model module in src/models/mod.rs. Inside an authorized tenant
execution, use the checked tenant connection to load the model, for example
`connection.load_model::<Student>(student_id).await?`. Ordinary Laravel model
queries can resolve through the application's central default connection.
Use `tenancy:make-migration add_age_to_students_table` for an alter stub. The Laravel
0.7 generator hardcodes the central path, so this command uses Laravel string
helpers and timestamp conventions with tenant-only, create-new writes.
Existing applications can set `tenancy.tenant_migrations_path` in their config.

## Enable tenant migrations

In the generated TenantServiceProvider, chain
`.tenant_migrations("app", operator, targets, tenant_files().into(), backend)`
on the configured provider. In src/config/tenancy.rs, before storing the config,
add `tenancy.extensions.push(stero_tenancy::provider::Selection::new(stero_tenancy::provider::Facility::Fleet, "app"));`.
Make the local tenancy variable mutable. The provider registers a lazy Laravel
singleton. The async targets function receives the opened TenancyManager and returns
trusted revision and operation ID pairs. Keep operation IDs stable across retries.
Use `.fleet("app", factory)` for a custom FleetConsole.
See [the working provider](tests/support/schools.rs). Keep fixture
credentials and test permissions out of applications. Verify with
`tenancy:migrate --tenant <id> --preview` first. Missing setup grants no access.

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
`tenants`, `domains`, `tenancy_revisions`, `tenancy_domain_order` and the lease, fleet and receipt tables. Queue and resource synchronization migrations are optional.
Only the authorized application command enrolls the fresh store.

**Do not modify `tenancy_meta`.** This visible table is mandatory, and it is
owned by the tenancy package. Do not edit its published migration, add an
application model for it, seed it, write to it, rename it, or remove it.
Restrict access to the dedicated registry identity; authorized operators may
inspect read-only. The package rejects detectable metadata corruption; see
the [metadata integrity and recovery contract](../docs/NATIVE_CENTRAL_REGISTRY.md#required-package-owned-metadata--do-not-edit).

## Existing installs

Applications generated by an earlier installer may still have
`src/config/tenancy_setup.rs`. Reinstall and skill updates preserve those
files and continue to inspect the legacy module if the config imports it.
Do not delete it in isolation. To adopt the new layout, manually move its
settings (including the choice constants, enums and `configure_services`)
into `tenancy.rs`. Move the remaining bindings into `pub mod setup` inside
the existing provider, using the settings from `super::super::tenancy_config`.
Expose the existing `tenancy_provider` module as `pub(crate)` if needed and
update imports from `tenancy_config::setup` to `tenancy_provider::setup`.
Keep the single provider and config registration. Verify the application
before removing the old file and refreshing the generated skills.
Complete an interrupted old-layout installation with its original installer
or review the partial files before retrying. No automatic migration or
deletion of customized application source is performed.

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

Fresh installations publish these files in dependency order.

- `0001_01_01_000004_create_tenants_table.rs`
- `0001_01_01_000006_create_domains_table.rs`
- `0001_01_01_000007_create_tenancy_tables.rs`

Keep applied filenames unchanged. Laravel uses their stems as migration IDs.
The installer stops if it finds the previous numbered files. Archive them
outside the migration directory only after confirming they were never applied.

The three core migrations create nine tables, including two application tables.
The installer publishes extra central migrations for services selected during
setup. Use `--services none` to opt out of detected services or list the
ones you want, such as `--services cache,queue`.

| Service | Migration | Additional tables |
| --- | --- | ---: |
| `queue` | `0001_01_01_000008_create_tenancy_queue_tables.rs` | 3 |
| `sync` | `0001_01_01_000009_create_tenancy_sync_tables.rs` | 5 |

To add storage to an existing installation, run the installer in the application
root. Choose `queue`, `sync` or `queue,sync`.

```sh
stero-tenancy tenancy:install --publish-migrations queue --dry-run
stero-tenancy tenancy:install --publish-migrations queue --yes
cargo run --locked -- migrate --database central
```

Use your central connection name. Rebuild the application to discover new
files. Grant the restricted writer access to the new tables, then configure
the corresponding service bindings before using them. Publication preserves
the saved service configuration and existing migrations. It never removes
tables or requires re-enrollment. If a previous combined migration already
created these tables, retain its ledger entry and avoid duplicate DDL.

Only `tenants` and `domains` are customizable. Both `tenants.id` and
`domains.tenant_id` are `VARCHAR(36)`. Keep the foreign key and unique hostname.
The independent `domains.id` defaults to an auto-incrementing integer. If you
choose a different primary key without a database default, supply the domain
row before binding its hostname. Add columns and indexes in the create closures before first
use or in later migrations. Leave package migrations and every internal
tenancy table unchanged. See the [mapping and upgrade guide](../docs/NATIVE_CENTRAL_REGISTRY.md#application-records-and-upgrades-from-alpha2).
Use a fresh central database for this alpha layout. Preserve existing files
and databases for separate review before changing an applied layout.

After the central migrations, use the existing [protected administrative
procedure](../docs/NATIVE_CENTRAL_REGISTRY.md#protected-startup-and-writes)
on a fresh, isolated central database. The operator verifies the complete
target inventory, provisions protected storage outside the database and
runs the application command below. Native V5 is the default for fresh
installs on one trusted Linux host. Application startup never initializes it.

Use a private existing parent directory for `tenancy.protection_directory`
(default `storage/tenancy`). Leave the final directory absent for first use.
SQLite requires a private central file (0600) in a private directory (0700).
Use an absolute URL such as `sqlite:///absolute/path/to/central.sqlite`.
For servers configure `tenancy.writer_connection` with a separate restricted
Laravel connection and [grant only runtime access](../tests/support/native_writer.rs)
after migration. To authorize installation, make `tenancy` mutable and edit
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

Run from the application directory with independent schema writers stopped.

```sh
cargo run --locked -- migrate --database central
cargo run --locked -- tenancy:install
```

The second command checks both Unix UIDs, scope, database identity and tenant
separation under the installation lock. Running it consents to initialize a
genuinely empty migrated registry. Repeat runs verify existing protection and
registry state. Preserve both after any interruption. Stop workers and follow
[offline recovery](../docs/NATIVE_CENTRAL_REGISTRY.md#v5-offline-recovery)
for missing, inconsistent or pending protection. Never provision replacement
state to bypass a failed open. Historical stores require separate review.

Only standalone protected-field schema installations use `tenancy_fields`.
Existing tables and records stay in place. Native tenant metadata is held in
the registry.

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
Feature edits are limited to new confirmed installations. On previously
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

Run `cargo test --locked --features installer --test install` from the
package root. The tests create a disposable application on the pinned Laravel Rust release, build
it with a locked dependency graph, and run the real CLI before and after a
config edit and reinstall.

For central-install acceptance, run the default SQLite fixture and the
server fixtures on freshly provisioned disposable servers only:

```sh
cargo test --locked --test configured_install
TENANCY_POSTGRES_PORT=<fixture-port> cargo test --locked --features postgres \
  --test configured_install configured_postgres_install -- --ignored
TENANCY_POSTGRES_PORT=<fixture-port> cargo test --locked --features installer --test install \
  freshly_scaffolded_postgres_app_installs_central_schema_from_config -- --ignored
TENANCY_MYSQL_PORT=<fixture-port> TENANCY_MYSQL_FLAVOR=mysql cargo test --locked \
  --features mysql --test configured_install configured_mysql_install -- --ignored
TENANCY_MYSQL_PORT=<fixture-port> TENANCY_MYSQL_FLAVOR=mariadb cargo test --locked \
  --features mysql --test configured_install configured_mysql_install -- --ignored
```

Use a disposable loopback fixture with the existing synthetic admin password
and a fresh server for each dialect. The PostgreSQL scaffold test requires
`psql`. Never point these tests at real databases.

## Fresh Laravel Rust applications

The first build uses the default package dependency and only the driver
features added by the wizard. It checks command discovery and denied enrollment
before adding the synthetic operator and migration fixtures. Dedicated runs
then exercise two tenants, HTTP membership, session separation, cache, disk,
queued reports and maintenance denial. Schema mode tests restricted roles
and overlapping record IDs separately.

Run from the package root with a clean skeleton from the pinned Laravel Rust release and a
new isolated loopback server per test. The [server fixture](tests/support/servers.rs)
creates synthetic databases, users and roles. Never point it at an existing
service. For schema mode first load the `tenancy_schemas` roles, grants
and records from [postgres_lab.sql](../tests/support/postgres_lab.sql).

```sh
export TENANCY_SCAFFOLD=/absolute/path/to/clean/skeleton
check_app() {
  TENANCY_DRIVER="$1" TENANCY_PORT="${2:-}" TENANCY_ISOLATION="${3:-dedicated}" \
    cargo test --locked --features installer --test install \
    consumer::laravel_scaffold -- --ignored --exact
}
check_app sqlite
check_app postgres "$POSTGRES_PORT"
check_app mysql "$MYSQL_PORT"
check_app mariadb "$MARIADB_PORT"
check_app postgres "$SCHEMA_PORT" schema
```
