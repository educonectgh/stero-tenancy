# Tenant configuration and provider

New installations publish the configuration, application provider, logical
tenant/domain models, tenant route module and staged central migration files.
The [installer](../installer/README.md) defaults to UUID v7 and dedicated
storage on the detected central engine. Only PostgreSQL offers separate
schemas. Review the `setup` module within `src/providers/tenant_service_provider.rs`
before binding application services. Guided and Quick settings live in
`src/config/tenancy.rs`; service binding code lives in the provider.
Existing installations using `src/config/tenancy_setup.rs` retain their
original files. Publication grants no access, creates no database and mounts no
routes. `ConfiguredTenancyProvider` registers the console provider once
and validates the entire named extension selection before invoking factories.

## One application-owned settings file

Start with `TenancyConfig::uuid::<Tenant, Domain>(DatabaseAdapter::Sqlite)`.
For custom keys or generators use `TenancyConfig::new(profile)`. Make the
binding mutable to change settings before `config.set(tenancy)`. Set
`installation.install_uids` to authorize the application installation command.
Reports and identification start empty. The `database` section selects named
central/template connections, independent central adapter, dedicated/PG-schema/shared-row strategy and
name prefix/suffix. The installer selects the dedicated migration fleet and
any requested services. A shared strategy requires an explicit PostgreSQL implementation.

Specify `database.central_connection` to name a central Laravel connection.
`database.central_adapter` is optional, independently validates the actual
central engine, and never changes the tenant adapter selected in
`TenancyProfile`. The provider checks configured connections before invoking
any factory. Mixed central/tenant driver pairs are permitted. Missing features,
missing names, unsupported URL/routing settings and engine mismatches fail
validation. A named tenant template still requires a typed connection.
Named connections require a direct source without read/write endpoint overrides
or initialization SQL. Named SQLite paths must be absolute and use the default VFS.
When both sides use SQLite, the provider requires distinct existing files
whose identities it can verify. For PostgreSQL and the MySQL/MariaDB family it conservatively rejects
overlapping database names even when endpoints differ. Application factories
still own physical identity verification after connection and must reject
aliases, remapped endpoints and overlapping tenant allocations.

### Authority and report bindings

The generated provider uses native V5 by default for fresh installations on
one trusted Linux application host. Run Laravel's `migrate` on the selected
central connection then [stero-tenancy tenancy:install --app](../installer/README.md#secure-initialization). Configure the
private `protection_directory` and server `writer_connection` first. Boot
never initializes or repairs a store. Tenant access still requires policy
approval. Use `TenancyConfig::open_registry` for explicit application access.

Move typed server bindings from `servers.tenants` to `reports.servers`.
Keep absolute SQLite paths in `reports.tenants` and exact command grants
in `reports.permissions`. Each canonical tenant ID may occur only once
across both target lists.

### Create and manage tenants

Inside an authorized central operation, use the bound config and initialized
registry. The [compiled example](../src/provider/profile.rs) uses the same
API for supported central stores.

```rust
let tenant = config.identity.create_generated(tenants, &TenantMetadata::default(), 3).await?;
let updated = tenants.replace_metadata(tenant.revision(), &data).await?;
```

Import `persistent_registry::{CentralRegistry, TenantMetadata}`. The last
argument bounds collision retries. Use `tenants.list().await?` to inspect
current records. On a revision conflict reload and reauthorize before editing.
A created identity grants no access or resources. For model-assigned keys use
explicit creation with a validated ID. Replace former `create_generated_in`
calls with `create_generated`.

Keep passwords out of `tenants.metadata`. This column holds unencrypted
application JSON. The application provisions the runtime role and supplies
credentials from protected storage. To persist a secret reference, seal it
with [Vault](../src/secrets.rs) and `Field::CredentialReference` in a separate
application-owned column. Native enrollment does not create `tenancy_fields`.
See the [generated guide](../installer/src/guide.rs) for PostgreSQL setup.

### HTTP and queues

For a generated host use `TenantServiceProvider::tenant_router` on a
separate tenant listener. Pass the application config, trusted hosts and
a live membership policy. It registers `src/routes/tenant.rs` through the
admitted plan and keeps the central welcome page on the original router.

For a custom provider set `tenancy.identification` to an `identification::Config` with exact hosts
and routes. For example, `Route::new("/orders", Mode::Tenant, Host::Domain)`
requires domain identification. Configure suffixes for subdomains and
entry hosts for path, header or query resolution. In the generated provider
use `ConfiguredTenancyProvider::from_registry(manager.clone()).ingress(policy, pipeline)`.
Open the installed manager with `TenancyConfig::open_registry` first. The
provider derives authority and directory from that manager. Supply the
membership policy and per-request pipeline as in the [application fixture](../installer/tests/support/application.rs).
Missing or duplicate gateway registration fails
boot. Authorize membership independently and serve the admitted routes via
`identification::strict_router(app).await?` on the dedicated listener.
See the [compiled route example](../src/provider/configured.rs).

Register the same ID-only operation with `IdQueue::register` on producer and
worker. Dispatch from the authorized tenant scope, bind the guarded driver,
and reload records inside the handler. Keep central jobs separate. See the
[compiled example](../src/queue.rs) and the [worker fixture](../tests/durable_admission/worker_boundary.rs)
for scope restoration and failed-job handling.

### Optional services

Register a named constructor with `.extension(Facility::Cache, "app-cache", register_cache)`
on the configured provider. In `src/config/tenancy.rs` select it using
`tenancy.extensions.push(Selection::new(Facility::Cache, "app-cache"))`.
An unregistered selection, duplicate selection, conflicting database strategy,
or missing driver feature blocks boot; an unselected factory never runs.
Factories run in configuration order and must only register services, not
perform DDL or issue grants. Keep built-in resource authorization, bootstrap
dependency checks, per-execution activations and cleanup intact.

| Facility selections | Existing interfaces to bind in the provider |
| --- | --- |
| CentralRegistry, Database, Fleet, Lifecycle, Pending | Durable registry, provisioners, fleet console, lifecycle/pool operations |
| Routes, Bootstrapper | Explicit route plan, `Pipeline` |
| Cache, Redis, Filesystem, Sessions, Queue | Guarded resources and ID-only job registry |
| TenantPreferences, Mail, Urls, Logging, Broadcasting, Search | Scoped context, delivery and application adapters |
| ResourceSync, Impersonation, Authentication, Monitoring, Frontend, Feature | Existing opt-in APIs or application-specific adapters |

Define typed application configuration sections for factory-specific options
such as cache store/prefix, disks and roots, queue transport, session policy,
pending count, migrations/seeders, and lifecycle choices in the same file.
This is an extension-selection and validation boundary, not a claim that every
listed facility has an automatic package factory or production-ready backend.
No new resource backend or unguarded native global helper is implied.

### Stancl configuration and provider coverage

| Stancl v3/v4 capability | Laravel Rust 0.7.0 behavior |
| --- | --- |
| Tenant/domain model and ID-generator bindings | Rust types and generated-ID policy are checked by `TenancyProfile`. Applications supply the query source and invoke authorized creation. |
| Central and tenant template connections, database managers and naming | Named connections are independently validated. The built-in report runtime selects dedicated tenant connections. Provisioners and schema/shared-row strategies require explicit application bindings. |
| Identification middleware, resolvers and tenant routes | Explicit ingress builds the authority-bound gateway. The application supplies directory, policy and pipeline and mounts its admitted route plan. |
| Lifecycle listeners, bootstrappers and provisioning pipelines | Applications register their implementations and configure the existing execution pipeline. Selecting a label does not install a listener or provision a database. |
| Cache, filesystem, queue, Redis, sessions, optional features and v4 resource syncing | Named factory selections provide extension points. They require application bindings and do not reproduce Stancl's automatic service rebinding. |
| Install publishing, migrations, seeders and command setup | The source installer publishes the scaffold. The provider registers commands. Schema writes require explicit operator authorization. Staged registry migration templates require a reviewed registry integration. |

See the pinned [v3 config](https://github.com/archtechx/tenancy/blob/v3.10.1/assets/config.php), [v3 provider](https://github.com/archtechx/tenancy/blob/v3.10.1/src/TenancyServiceProvider.php), [v4 config](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/assets/config.php) and [v4 provider](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/TenancyServiceProvider.php).

### Independent review acceptance criteria

- Exercise default, SQLite-only, PostgreSQL, MySQL/MariaDB and all-feature
  configurations. Verify all sixteen central/tenant engine pairs under all
  features, disabled/mismatched drivers, invalid names and zero factory calls
  on rejected configuration. SQL Server is not a driver in pinned Laravel Rust 0.7.0.
- Prove a configured central connection cannot be used as a tenant connection,
  including aliases/endpoints, and ensure scope and permissions are unchanged.
  Runtime mixed-engine persistence is a distinct gate from typed validation.
- Check config-driven behavior against real service bindings: named extensions
  are not automatic implementations. Report unsupported behavior explicitly.
- Fresh install and repeated install preserve customized config, provider,
  route, models and migration files byte-for-byte. Confirm generated source
  compiles and commands register once; never execute DDL on provider boot.
- Check the missing/conflicting schema-adapter diagnostic, denial and failed
  migration paths without disclosing credentials or permitting retries that
  overwrite existing data. The independent native schema command in #58 must
  preserve these diagnostic and authorization properties when integrated.
- Local gates: `cargo test --locked --test configured_run`, the same with
  `--features postgres`, `--features mysql` and `--all-features`,
  `cargo test --locked --no-default-features --test provider`,
  `cargo test --locked --features installer --test install`, and formatting.
  Run the ignored database fixtures separately on disposable servers.

## Published schema/model boundary

The installer publishes three central migrations for tenants, domains, and
tenancy internals. The third, `0003_create_tenancy`, includes queue replay and
resource synchronization tables. Keep all three in the central ledger. The restricted application
writer requires DML on these tables and must never run migrations.
The migration rejects existing objects to avoid adopting partial state.
If a server stops during DDL, stop workers and inspect the ledger and
objects with the schema owner. Restore the pre-installation snapshot
before retrying on a clean database. Never erase replay history to
make enrollment pass.

`src/models/tenant.rs` and `src/models/domain.rs` implement the typed model
contracts and are deliberately not unrestricted ORM writers. The installer
publishes native Laravel migration templates directly under
`database/migrations/` and creates the configured tenant migration directory,
`database/migrations/tenant/` by default. Laravel's ordinary registered migration set
discovers the three central files and excludes subdirectories. Run only against the explicitly
reviewed central connection. The identity, domain, metadata,
lease, fleet and receipt tables remain experimental. Migrating does not initialize or select a
second authoritative registry or switch existing tenants to it.
The visible `tenancy_meta` table is required and package-owned. Never
configure it as an application model, edit its migration, seed, directly
write, rename, or drop it. Treat detected integrity violations as fatal to
the affected registry; do not reopen or fall back automatically.
The present durable registry remains SQLite; its leases, domain ownership,
operation journals and reconciliation are not moved by a configuration flag.
The central install command can use the explicit adapter from the application
or the configured `tenancy.installation.install_uids` allowlist. For the latter,
connection precedence is explicit override, named central, then Laravel's
configuration-time default (`DB_CONNECTION` / `DATABASE_URL`). It never uses
the database manager's active tenant default. The override may use a different
login on the same named target; a conflicting target is rejected. With no
named central, the override explicitly designates the central target. A missing
or invalid connection does not fall through to another connection.
Named engine settings alone grant no schema permissions. The native installer
checks unified reports and the named tenant template for overlap before DDL.
Source publishing preserves existing files and custom edits, reporting old
migration locations or conflicting migration content before publishing. See
the [installer's existing-install guidance](../installer/README.md#existing-installs).

Laravel 0.7.0's URL parser is not public. Central URL resolution therefore accepts
a deliberately restricted subset of its native driver options: explicit host,
login and database, percent-encoded credentials, verified TLS mode and CA/client
certificate paths, and supported cache/application-name/charset settings.
Routing overrides, startup SQL, sockets, duplicate/unknown URL parameters and
unverified remote TLS fail closed. SQLite defaults resolve relative to the
application base path; explicitly named and override paths must be absolute.
Central installation only opens existing files, even when the application's
SQLite default uses `mode=rwc`. It never creates a central database/file.

The built-in server provisioners check their actual authenticated provisioning
login before physical database creation: PostgreSQL needs CREATEDB (or
superuser); MySQL and MariaDB need direct CREATE on the target database and
INSERT on its ownership table. When MySQL partial revokes are enabled,
global grants alone cannot prove access to the target database. Use an
explicit database grant. SQLite provisioning checks effective write/search
access to the configured tenant directory. These checks are operation-specific,
not new boot prerequisites, and do not grant privileges. Application-defined
provisioners remain explicitly bound; their factories can use
`tenancy.installation.resolve_connection` to obtain typed central login options, but
must retain their own physical identity, authorization and privilege checks.
Receipts/leases still follow their existing reservation and recovery protocol.

## Reporting connections

Use `tenancy.reports` in the generated configuration. Existing standalone
console applications using separate `Tenancy` and `TenancyProfile` sections
can move the report bindings into `tenancy.reports` and the profile into
`TenancyConfig::new(profile)` together. Remove the two old sections. Mixing
the two forms fails boot. The tenant engine and central connection are independent.

| Adapter | Required Cargo feature | Static reporting bindings |
| --- | --- | --- |
| `Sqlite` | `sqlite` | Absolute paths in `reports.tenants` |
| `Postgres` | `postgres` | Typed PostgreSQL connections in `reports.servers` |
| `MySql` | `mysql` | Typed MySQL connections in `reports.servers` |
| `MariaDb` | `mysql` | Typed MariaDB connections in `reports.servers` |

When a profile is present, `tenancy:run` refuses unselected profiles, unavailable
features, mismatched engines, mixed adapters and connection URLs before calling
an application command. Leave the SQLite list empty for server engines. For
existing applications that do not yet supply a profile, the previous explicit
per-tenant binding behavior is preserved. A single profile selects one engine;
it does not automatically provision databases or change existing allocations.
Host-owned provisioning should use `RegisteredProvisioning::new_configured`
with the resolved profile: it checks the actual adapter capabilities and the
canonical tenant IDs while preserving central authorization. Explicit durable
fleet bindings remain host-owned; the profile does not grant fleet access or
construct privileged provisioning credentials.

## Models and IDs

Use actual Rust model types, not class-name strings. Your domain model's
`tenant_key()` refers to the tenant's key, not the domain record's own primary
key. `profile.tenant_id(&school)` and `profile.domain_id(&domain)` validate
the selected model type, key kind and optional namespace. In application
bootstrap use `profile.model_registry(source)` to bind the configured tenant
model to your existing central query source, then wrap it in the existing
issuer-bound registry. No automatic ORM querying, domain ownership inference,
or new authority is introduced.

Choose the key kind and generation policy to match your application's native
model and storage (including integer width and capacity for generated keys):

| ID-generation policy | Key kind |
| --- | --- |
| `IdGeneration::ModelAssigned` | Any supported kind; existing, manually supplied or DB-generated keys |
| `BuiltinIdGenerator::Uuid`, `UuidV7` | `Uuid` |
| `BuiltinIdGenerator::Ulid` | `Ulid` |
| `BuiltinIdGenerator::RandomInteger` | `SignedInteger` (nonnegative i64) |
| `BuiltinIdGenerator::RandomString { length }`, `RandomHex { bytes }` | `Text` |
| `IdGeneration::Custom(Arc::new(generator))` | Declared kind, including a custom tag |

Built-in generators are wrapped in `IdGeneration::Builtin`. For an existing
model key, map it using `tenant_id` and use explicit registry creation; for
generated IDs call `profile.create_generated(&registry, &metadata, attempts)`
inside existing central authorization. This uses the existing bounded collision
retry and registry uniqueness checks. The generator supplies unnamespaced
candidates of the configured kind; the registry applies a trusted optional
namespace (`with_namespace`). It does not persist or create an ORM model for you.
Selecting an ID policy never rewrites existing records or generates IDs during
lookup. A domain's independent primary key remains application-owned.

Static CLI bindings and exact command permissions use canonical key payloads
(for example lowercase UUID text or canonical integer strings), consistently
interpreted through the selected kind and namespace. Switching kinds or
namespaces on an existing deployment requires an explicit migration, not a
configuration-only conversion.

For protected administration and recovery see [Native central registry](NATIVE_CENTRAL_REGISTRY.md).
