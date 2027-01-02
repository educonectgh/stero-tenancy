# Package source

Applications start with the [generated provider and config](../docs/TENANCY_CONFIG.md).
The crate root exports `TenancyConfig`, `DatabaseAdapter` and
`ConfiguredTenancyProvider` with the default features. Use the configured
provider alone in generated applications.

The optional [testing module](testing.rs) builds isolated Laravel applications
for the [tenant testing helper](../docs/TESTING.md). Each test gets its
own authority. [RefreshTenancy](testing/refresh.rs) shares prepared schemas
through Laravel's transactional SQLite slots.

## Internal runtime

Dedicated database admission uses the existing `database` catalog and
`durable` execution scope. The catalog pins the registry handle and revision.
Each durable connection also pins its issuing execution through a weak
reference. Obtain a new connection inside each grant, including retries for
the same tenant. The [V5 fixture](persistent_registry/native/admission_tests.rs)
exercises this boundary independently of public provider activation.

V5 admission and trusted effects reuse the process locks in
[`recovery`](persistent_registry/recovery.rs). Offline decisions belong
to the native lease, receipt and fleet modules. Follow the
[single-host recovery procedure](../docs/NATIVE_CENTRAL_REGISTRY.md#v5-offline-recovery)
before starting a replacement worker.

The crate-private constructor on the [configured provider](provider/configured.rs) builds
`NativeAdmission` from trusted configuration and shares it with the gateway,
report catalog, guarded queue, projection listener and fleet console.
It binds the memory store and filesystem to that registry.
The local issuer and registry stay inside the package. Handlers
resolve the configured connection per execution. Resources compare the
exact registry handle before acquiring an operation lease. See the
[internal runtime boundaries](../docs/NATIVE_CENTRAL_REGISTRY.md#internal-application-runtime).

For experimental V5 provisioning, use
[`persistent_registry::fleet::NativePool`](persistent_registry/fleet/pool/native.rs)
with that same admission handle. The [allocation lifecycle](../docs/NATIVE_CENTRAL_REGISTRY.md#v5-provisioning)
describes when to claim, prune, migrate and retire a slot.

## Console-only hosts

Register `provider::TenancyConsoleProvider::default()` once in `with_providers`.
The [example host](../examples/console_host.rs) lists commands without adding
HTTP ingress or connecting to storage. Run `cargo run --locked --example console_host --no-default-features -- list`
for `tenancy:install`. With `--features postgres` the list also includes
the [tenant commands](../docs/TENANT_COMMANDS.md) and the compatibility
entry point `tenancy:fleet`. For a server-only host, pass
`--no-default-features --features postgres` or `--no-default-features --features mysql`.

For native applications follow the [authorized installation procedure](../installer/README.md#secure-initialization).
Run the central migrations before `tenancy:install`. The operator command
initializes or verifies the protected registry. Only a standalone
`CentralTenancy` installation without `TenancyConfig` runs the two protected
field changes through Laravel's schema builder. For a custom schema adapter, call
`.with_schema(issuer.verifier(), central_store)` instead. If the host
already uses `TenancyProvider`, register the default console provider and let
the HTTP provider supply the schema. `tenancy:install` rejects configurations
where multiple schema adapters are enabled. For fleet operations, bind a
`durable::console::FleetConsole` with the host's registry authority and
operator in `with_services`. Commands fail
without their services. Keep new package commands in this provider under
their existing feature gates and update the expected list in `tests/provider.rs`.

### Running a tenant report

Use the default `sqlite` feature on a Unix host with Laravel for Rust 0.7.0.
Start with the [application](../examples/tenant_report/main.rs) and its
[config/tenancy.rs](../examples/tenant_report/config/tenancy.rs). Register
`ConfiguredTenancyProvider::default()` once and load the file with
`.with_config(tenancy::configure)`. Set `TenancyConfig.reports` and use an
installed central registry with matching tenant identities.

- `tenants: Vec<(String, PathBuf)>` maps canonical IDs to distinct, existing
  SQLite files by absolute path. The example reads `SCHOOL_A_DB` and
  `SCHOOL_B_DB` from `Env`. Keep these paths and their parent directories
  under trusted control, separate from the central database and stable for
  the host's lifetime. Restart the process after changing the mapping.
  For a WAL-mode database, SQLite needs usable `-wal` and `-shm` sidecar files
  or permission to create them in the parent directory. For a read-only
  directory, prepare a report copy in rollback journal mode before deployment.
- `permissions: Vec<RunPermission>` grants exact invocations.
  `RunPermission::new::<Report>(1000, A, &["--label", "Morning report"])`
  authorizes only the specified command type, tenant and ordered arguments.
  Replace 1000 with the trusted operator's numeric Unix UID. Both real and
  effective UIDs must match. Accounts sharing a UID share permissions.
  Protect the config and environment from callers. Never take operator
  identity or database paths from forwarded arguments.

Each existing application database in the example has a `records` table
with an integer primary key `id` and a text `marker` at ID 1. Follow the
[report example](../examples/README.md) for registry and tenant configuration.

In the host binary the syntax is
`cargo run --locked -- tenancy:run --tenant ID -- COMMAND [ARG ...]`.
Select exactly one tenant. The first token after the separator names the
configured command. The rest go to its clap parser as individual arguments,
including flags and spaces. There is no shell expansion by the runner.
Unknown tenants, extra arguments, missing permissions and unavailable
databases fail before the handler runs. The handler's exit code is preserved.

Only allow trusted, short-lived Laravel `Command` types that use
`Inject<ConfiguredTenantConnection>` from `stero_tenancy::provider` for
tenant data. The provider resolves that
connection inside the admitted scope and checks the selected SQLite database
before dispatch. It never switches Laravel's default connection or redirects
ordinary `laravel::db` calls. The command type is invoked directly, so it
needs no public top-level registration. Commands requiring isolation locks,
ticks, long-running commands and `tenancy:*` commands are unsupported.
This workflow does not provision databases, run migrations or provide
durable admission for a changing fleet.

#### Server databases

Enable `postgres` for PostgreSQL, or `mysql` for both MySQL and MariaDB.
Keep the existing `Tenancy` section for exact permissions and optional SQLite
files. Use its `servers` list for typed Laravel connection
options (one distinct database and restricted account per tenant):

```rust
use laravel::config::database::{ConnectionConfig, PostgresOptions, SslMode};

// In the generated config callback, before config.set(tenancy).
tenancy.reports.servers.push((
    "school-a".into(),
    ConnectionConfig::postgres(PostgresOptions::new()
        .host("schools.example.test")
        .database("school_a")
        .username("school_a_reports")
        .password(env.get::<String>("SCHOOL_A_REPORT_PASSWORD").expect("report password"))
        .ssl_mode(SslMode::VerifyFull)),
));
```

For MySQL use `ConnectionConfig::mysql(MySqlOptions::new()...)`; for MariaDB
use `ConnectionConfig::mariadb(MySqlOptions::new()...)`. Grant each report
account only read privileges on its assigned database; never supply a central
or administrative login. Keep database/account mappings stable and unique
and use verified TLS (plaintext is restricted to disposable loopback labs).
The runner establishes read-only sessions and checks the database, account
and MySQL-compatible dialect before dispatch. URL sources, endpoint overrides,
custom init SQL and unsupported driver configurations are rejected. The
server catalog uses one native connection per configured tenant, with a
five-second acquire timeout. Credentials are not accepted on the command line.
The command syntax and injected connection type do not change.

The server acceptance tests use synthetic fixture databases:
`cargo test --locked --features postgres --test configured_run configured_postgres_reports -- --ignored`
with the PostgreSQL fixture port, and
`cargo test --locked --features mysql --test configured_run configured_mysql_reports -- --ignored`
with the disposable server's `TENANCY_MYSQL_PORT` and
`TENANCY_MYSQL_FLAVOR=mysql` or `mariadb`.

## Phase 5B review boundaries

Use `dispatch_batch` for authorized exact groups and `unique_until_expiry` for bounded duplicate suppression at reservation. Server `dump_schema`, `load_schema` and `compact_schema` require offline operation, compatible versions and the trusted original migration manifest. See the maintenance guide for interrupted commits and limits.

See [the maintenance guide](../docs/PHASE_5B.md) for pending migrations, RLS administration and expiry callbacks. Server runs and pool file migration reserve the central registry writer before validating revisions. Keep confirmation callbacks short and avoid reentering the registry. A server commit and its central transaction are separate. Reconcile server ledgers after an interrupted operation before selecting retries.

Use the offline SQLite dump only for an unseeded, fully migrated schema. Treat dump contents as sensitive schema metadata. Loading replays trusted migrations and compares SQLite version, manifest and definitions inside the transaction. Compaction rejects pending allocations and requires every active registry identity to be in the catalog and match the dump. The registry writer lock keeps the active set fixed while histories are compacted. Older package versions cannot read compact checkpoints.

Register `IdQueue::on_exhausted` with a versioned operation for the second settled handler failure. It runs under the admitted scope. An unresolved child lease also prevents retry. Make the callback idempotent. Optional `workflow` retains up to 1024 revision-bound targets, runs one at a time and skips completed steps on resume. Use a durable job system for restart recovery.

Use the [console provider setup](#console-only-hosts) and bind `FleetConsole` only in a trusted operator application. `tenancy:fleet list --all --status active` reads the registry. Attach one authorized pool with `with_pool` for pending listings and refill. `--tenant` accepts the IDs printed by `list`, including the `key:` form for typed or namespaced identities. `down`, `up` and `link` require one explicit tenant ID. Supply an `Operator` that rejects unknown commands and validates every argument after `--` against the authenticated operator’s permissions. It receives the original argument vector and returns an exit code and operator-safe stdout and stderr. The adapter prefixes each output line with its scope. `execute_selected` validates the entire selection before entering each scope in canonical byte order. Cancellation is observed between operations. Abrupt cancellation can require lease reconciliation.

For offline SQLite use `preview_fleet` with explicit active IDs, review every report, then `confirm` with a limit of 1–32 and an application authorization decision per report. Stop applies between waves. Confirmation, schema load and compaction record durable receipts before tenant writes. Cancellation or a lost acknowledgement can leave a receipt unresolved even when a tenant commit survived. Inspect the affected ledgers and use `review_database_event` in a stopped-worker maintenance process before resuming affected tenants. Skipped work and acknowledged rollbacks may be previewed again. `preview_central_fresh` preserves tenant files. Additional cleanup requires `include_retired`, exact retired revisions and separate confirmation. Check `unresolved` and inspect physical state before retrying.

### Tenant lifecycle commands

Bind `FleetConsole::with_lifecycle(pool, tenant_migrations, tenant_seeders,
central_migrations)` in the trusted operator application. The existing
`with_migrations` method remains valid for migration, rollback and fresh;
seeding requires an explicitly configured nonempty seeder manifest. Use
one or more explicit `--tenant ID` selectors, or `--all` for the configured
pool's active allocations. See [Laravel tenant files](../docs/TENANT_COMMANDS.md)
for forward migrations. Fresh is available for managed reversible steps only.

```sh
tenancy:list --all
tenancy:migrate --tenant school-a --preview
tenancy:migrate --tenant school-a
tenancy:seed --tenant school-a --preview
tenancy:seed --tenant school-a
tenancy:fresh --tenant school-a --preview
tenancy:fresh --tenant school-a --confirm
```

Existing `tenancy:fleet` scripts retain their previous syntax and reversible
manifest handling, including legacy rollback. `tenancy:fresh` reverses the
managed migrations, clears their seeder history and reapplies migrations;
run `seed` separately. It does not drop unmanaged tables or the allocation
marker. `seed` applies outstanding named seeders once, after all migrations.
For dedicated server databases, bind one of the same-registry provisioners
instead of the SQLite pool:

```rust
// PostgreSQL (postgres feature)
let service = FleetConsole::new(issuer, operator)
    .with_postgres_lifecycle(provisioner, tenant_migrations, tenant_seeders)?;
// MySQL or MariaDB (mysql feature), using its matching MySqlFlavor:
let service = FleetConsole::new(issuer, operator)
    .with_mysql_lifecycle(provisioner, tenant_migrations, tenant_seeders)?;
```

Use one maintenance backend per console. The provisioner must be created
under its authorized central scope for the same registry, with trusted,
immutable allocations and a separate control database. Provision and verify
ownership before use; static report connection configuration is not a fleet
maintenance configuration. Register the service through `with_services` and
the existing console provider. `--all` selects active mapped allocations only;
an explicit unmapped, duplicate or retired ID is rejected. Server commands
use the same syntax and additionally support tenant `migrate`. They do not
support pending allocations or central migration through the server adapter.
No new lifecycle command accepts `--central` or pending
allocations; `migrate` retains its existing opt-in pending and separate central
behavior. Every target and its complete options must pass operator policy
before any mutation. Work requires drained tenants and stopped workers,
uses the existing transaction/receipt reconciliation, and reports preview,
success or failure per target. An acknowledged rollback can be retried;
inspect unresolved receipts before repeating uncertain operations.
For PostgreSQL, acknowledged transaction rollbacks may be retried; uncertain
commits require receipt reconciliation. MySQL/MariaDB can implicitly commit
DDL: failed maintenance can leave an unconfirmed receipt and physical pending
marker. Inspect both before any recovery; do not automatically clear either.
The provisioner locks the drained runtime account before changes; separately
verify runtime grants and unlock the account only when safe. This workflow
does not cover PostgreSQL shared-schema or SQL Server strategies.

## Interactive tenant shell

Run `tenancy:fleet shell --tenant <id>` in the trusted operator application. Enable access through `Operator::permit("shell", &[], Some(id))` and allowlist the commands and arguments the operator may use. The prompt accepts whitespace-separated words as literal arguments. Use tenant-bound application APIs in handlers and return operator-safe output. The shell provides no host command execution or code evaluation.

Each command rechecks policy and admits a fresh execution against the tenant revision observed when the shell opened. The shell rejects fleet reentry and tenant-selection options. It holds no tenant lease while waiting for input. Enter `exit` to close the session or press Ctrl+C at the prompt. Policy revocation or a failed admission closes the shell. An abrupt stop during a native operation still follows the durable quarantine and reconciliation rules.

## Tenant monitoring

Under the matching central grant, create a `resources::monitoring::Monitor` and share it through `ResolveDurableTenant::with_monitor` and `IdQueue::with_monitor` on the same registry handle. Mount tenant reads behind application monitoring authorization and durable admission. `tenant_events()` reads only the admitted revision. Central callers may use `tenant_events_central(id)` for an explicit tenant and `central_events()` for central jobs. Apply independent operator policy before granting central access and keep HTTP responses private.

The monitor keeps the latest 128 events per observed tenant and for central jobs in process memory. Tenant rotation hides the prior revision. Traces contain timestamps, elapsed time and a coarse outcome. Job events contain a native job ID, attempt number and handler state. The monitor never stores paths, query strings, headers, bodies, operation names, model IDs, payloads or error text. An interrupted handler can leave a started event. Handler completion describes the attempt before broker acknowledgement. This feed covers completed admitted HTTP responses and admitted handler attempts on configured adapters. It has no durable or cross-process aggregation and does not expose Laravel's raw logs or failed-job store.

## Tenant auth and API tokens

Use Laravel's native login, identity verification and account handlers with an application-owned tenant-aware user provider. Issue a tenant session through `Sessions` after authentication and mount its guard after durable admission. Fortify and Jetstream account screens and team workflows are application features.

For an API, create `Tokens` under the matching central grant and pin the issuer, audience, guard and absolute lifetime. Issue tokens only after authentication and explicit issuance policy. Implement Laravel's `RequestGuard` by calling `Tokens::authenticate` with a live membership policy and mapping the verified identity to the application's user type. Register the guard as a container service and mount `Authenticate::via` downstream of durable tenant admission. Keep bearer routes free of permissive fallback guards. Use TLS and avoid logging or caching bearer credentials. The store retains digests, identity and expiry. Use the same durable store configuration across nodes, and revoke with `Tokens::revoke` from the issuing tenant. This covers first-party personal tokens and browser sessions. OAuth delegation, refresh tokens and Passport protocol endpoints remain outside the verified scope. [Runnable guard example](../tests/durable_admission/phase4.rs)

## Tenant permissions and private media

Construct `Permissions` with an immutable role-to-permission manifest shared by all nodes. Pass identities from the authenticated request. Authorize calls to `assign` and `Media::set_acl` separately as administrative actions, and keep raw disk access in trusted code. Use a dedicated private disk for each ACL policy. Make object names stable and remove an existing ACL before reusing its name for different content. Applications must coordinate object writes and ACL changes because they are separate operations.

`Permissions::allows` and `Media::stream` consult live, revision-scoped grants. Mutable grants are uncached, so subsequent reads observe committed changes across nodes sharing the store. The media reader checks the disk-specific object ACL and role assignments together before opening the guarded tenant file. A missing ACL denies the read. Revocation affects subsequent decisions. An admitted stream may finish.

## Tenant frontend routing

The `inertia` feature enables Laravel Rust's native Inertia integration independently of tenancy database selection. Durable sessions and registry-backed frontend examples require database support. For the SQLite example below, keep the default features or explicitly select `features = ["sqlite", "inertia"]` when using `default-features = false`.

On dedicated tenant frontend routes, run durable admission first, then `sessions.middleware(policy).protect_against_csrf()`, then `laravel::inertia::middleware`. Use a tenant session configured for these routes and apply CSRF protection consistently to every cookie-authenticated write. Keep guest routes under their own protection and avoid stacking Laravel's default web session group on these routes.

Expose the request's `CsrfToken` only as a private authenticated page prop and send it as one `X-CSRF-TOKEN` header on mutations. A safe page request initializes the token for the session. It survives ordinary cookie rotation and expires with the session. Missing or incorrect tokens return 403 without consuming the session cookie. Keep safe methods read-only and keep responses out of shared caches.

Use `SqliteRegistry::current_vite_asset` with a trusted production manifest and fixed entry name. It uses the admitted tenant revision's single registered HTTPS host and validates the fingerprinted asset path. Configure that host to serve the trusted build. The tested setup covers Inertia page visits, partial reloads and writes with public production assets. Livewire, SSR, Vite development servers and multi-origin assets are outside this coverage. [Integration test](../tests/durable_admission/phase4.rs)

## Tenant admin routes

Mount durable tenant admission and authenticated session middleware before tenant admin routes. Enable session CSRF protection for browser writes. Attach `permissions.require_permission("view")?` to reads and the appropriate action permission to each write. Register permissions from trusted route configuration. The middleware uses the authenticated `Identity` extension and checks current tenant roles before calling the handler.

Use the checked catalog's `current()` connection in tenant handlers and accept local record IDs. Keep central actions on a separate route group with independent operator authentication and policy. Issue a matching central grant only after that policy authorizes the action. [Runnable admin integration](../tests/durable_admission/phase4.rs)

## Rust scope helpers

Use `within_central(&verifier, async { ... })` for an operation on a centrally bound service. Use `within_tenant(&owner_snapshot, async { ... })` for an operation bound to a tenant resource. Capture these bindings during trusted setup. The helpers check the existing scope without issuing a grant or switching tenants. Use `run_central` or `run_tenant` with an application-authorized grant to enter a scope.

```rust
let report = within_central(&registry_verifier, async {
    registry.list().await
}).await??;

let record = within_tenant(&record_owner, async {
    connection.find::<Record>("records", 1).await
}).await??;
```

The outer result reports a scope error. `Missing` means there is no active scope, `Conflict` means the scope, issuer or tenant does not match, and `Stale` means authority was rotated or revoked. The inner result comes from the operation. The helpers check scope on every poll. Keep the catalog's own durable admission and lease checks in place for database work. [Runnable scope tests](../tests/foundation.rs)

## Phase 5C review boundaries

Register `Delivery::subscription_channels` as a Laravel POST handler behind durable admission and authentication. Bind the owner revision, topic and named Reverb connection at registration. The application must independently verify membership and protect the route against CSRF. Register new handlers when a revision changes.

Use `Delivery` in Laravel application scope with immutable, dedicated Resend and Reverb names configured at startup. The application verifies credentials and actor permissions and supplies the sender and membership policy. Use separate credentials per tenant and reject untrusted configuration. An ID-only worker can invoke the named mailer after durable admission. Timeout does not prove non-delivery. Choose an idempotency strategy before retrying real notifications. The subscription check returns the presence identity for the application to bind. Tests use synthetic keys and local TCP receivers. `search_index` uses a tenant database table with a trusted application prefix and bound search terms, limited to 100 results. It requires an application migration. External search drivers are outside this boundary.

Use `reconcile_sync` to find an outstanding delivery after interruption. Provision a table per resource type with a unique integer `id`, unique text `global_key`, bigint `version` and text `body`. Pass the trusted table name and delivery to `TenantConnection::apply_projection`. Only acknowledge after the outermost commit. Retain tombstones.

Mount `ActorGuard` after durable admission. Its trusted callback supplies independently authenticated actor and permitted target IDs. Set the redeemed session with `Secret::session_cookie` on an HTTPS response and revoke through `ActingAs::logout` on a protected logout action. Never derive identity from user-controlled headers. For private assets, register a GET handler calling `Disk::serve_asset` with an explicit request policy and the trusted tenant authority.

`temporary_url` authenticates the host, path, canonical ID, expiry and revision with a dedicated Laravel Encrypter. Supply a trusted public Vite manifest to `vite_asset`. Only fingerprinted JS and CSS entry paths under assets are supported. Keep private data out of those bundles and configure cache headers in the serving application.

Install `persistent_registry::sync` in the central registry before use. Choose a stable resource type and nonzero global key, configure separate creation and update fields, and authorize the exact mutation and source. Restrict these fields to public data. The queued listener uses a durable claim for each destination. For an application-managed delivery path, fetch `pending_sync` with the exact target revision and version, serialize destination writes, apply idempotently and acknowledge the returned version. Use one delivery path per destination. Detach keeps its event provenance and local ID reservation. Force deletion clears the current fields and leaves a tombstone. [Sync recovery and rebind](../docs/PHASE_5C.md#recovery-and-security)

Declare ingress names with `Route::named` and register the validated `Config::named_pattern` paths on Laravel Rust. `background_url` requires one registered HTTPS domain. `redirect_url` accepts an exact approved path and only a positive page number. Domain ownership verification before registration remains the application’s responsibility.

Install impersonation explicitly under central authority. Bind `Subject` to the authenticated actor, intended local user and active revision. Validate policy on issuance and independently authorize every tenant operation. Exchange the bearer once, keep the replacement secret in protected session storage, call `check_session` on every use and revoke on logout. Maximum lifetime is 15 minutes including the session. The registry writes issue, redemption, access and revocation audit records in the same transaction. Never log credentials or raw request URLs. `Field::Application` binds ciphertext to a trusted schema name. Rotate with the existing vault bridge.

On Unix, create `Disk::asset_policy` under central authority with an allowlist and dedicated Encrypter. Issue `temporary_asset` within durable scope and call `download` with the exact trusted HTTPS URL after tenant authorization. Tickets permit repeat use until expiry within the bound scope. Downloads are private attachments capped at 4 MiB. The application supplies routing and must redact query strings.

The opt-in [fleet module](persistent_registry/fleet.rs) provides pending allocation, activation, maintenance and the lifecycle journal. Read the [Phase 5A operating constraints](../docs/PHASE_5A.md) before enabling the scheduler or performing cleanup.

The foundation exposes a validated, typed local `TenantId`, an explicit central registry contract, privileged authorization issuer and future-local execution grants.

## Using the foundation

Trusted application bootstrap creates a single `Authority` for the application/registry, activates only eligible tenant identities, and distributes its read-only `AuthorityVerifier` to resources. The issuer is a privileged capability; do not inject it into ordinary business handlers or derive it from request data.

```rust
use stero_tenancy::{Authority, TenantId, run_central, run_tenant};

async fn example() -> Result<(), stero_tenancy::ScopeError> {
    let issuer = Authority::new();
    let school: TenantId = "school-a".parse().unwrap();
    issuer.activate(&school)?;
    let verifier = issuer.verifier();

    // Trusted policy authorizes central work before issuing a central grant.
    run_central(issuer.grant_central()?, async { /* central work */ }).await?;

    // Observe the active incarnation BEFORE independently authorizing a tenant.
    let candidate = verifier.snapshot_tenant(&school)?;
    // Trusted application policy must authorize this candidate and intended work.
    let grant = issuer.grant_tenant(candidate)?;
    run_tenant(grant, async { /* protected tenant work */ }).await?;
    Ok(())
}
```

- At bootstrap wrap the raw registry adapter in `BoundRegistry::new(&verifier, raw_registry)` and expose only the wrapped registry to business code. A lookup inside issuer-bound central scope (`lookup_tenant(&bound_registry, &id)`) establishes existence only; it cannot substitute another verifier. Non-cloneable grants are consumed on entry; stale snapshots/grants, a different issuer and closed parent scopes deny.
- `require_central` and `current_tenant` describe the current scope; use `verifier.require_central()` or a resource's bound snapshot (`require_current`) at protected boundaries. A local ID match alone is not authorization.
- Each poll rechecks the exact enclosing scope and current generation. Same-tenant and central-to-tenant nesting work; other transitions deny for now. Raw spawned tasks have no grant. An independently issued grant must be explicitly consumed for new work.
- `retire` invalidates the old incarnation; `activate` creates a new generation. `rotate_tenant` invalidates all grants and resource snapshots for that tenant, and `rotate_central` invalidates old central grants. This process-local implementation does not persist grants, implement individual actor revocation or coordinate nodes. Do not reassign or destroy live resources on the basis of rotation alone.

Executor scoping uses Tokio. The HTTP adapter uses Laravel Rust's public middleware and routing APIs, originally verified on 0.6.0.

## Typed identity and model contracts

Use `TenantId::from_key(&native_key)` for an integer, string, Laravel Rust UUID/ULID or application-defined `TenantKey`. Normal string parsing remains text-only. Use `with_namespace(&namespace)` where configured; never replace an existing namespace or compare `as_str()` alone. A string `"42"`, signed integer `42` and unsigned integer `42` are different tenants. `canonical_bytes()` distinguishes kind, namespace and value; ADR-003 proposes this as the experimental registry BLOB key only; it is not an approved production or wire format, connection name or credential.

Implement `TenantModel` with the associated key type and actual key field, and `TenantDomain` with the associated tenant key and domain value. No base-model inheritance or prescribed column/schema is required. Wrap a central `TenantModelSource` in `ModelRegistry::new(source, namespace)` and then use it as the raw adapter to `BoundRegistry` or `ResolveTenant`. It maps the returned record's own key; the bound registry checks exact canonical equality. The source must query the correct central store with the configured key kind/namespace. A domain record alone does not establish host ownership.

For typed route keys configure the same namespace and mapping at trusted bootstrap:

```rust
let namespace: TenantNamespace = "schools".parse()?;
let resolver = ResolveTenant::new(issuer, ModelRegistry::new(source, Some(namespace.clone())), authorizer)
    .with_key_parser(move |value| TenantId::parse_key::<i64>(value)?.with_namespace(&namespace));
```

This strict parsing rejects ambiguous aliases. A custom application key can use a stable explicit tag via `TenantId::custom`; the application must ensure its mapping is injective. Policies must compare full `TenantId` values.

## Durable central registry (experimental)

`persistent_registry::RegistryError`, `TenantMetadata`, `RegistryRevision`,
`RegistryRecord`, `TenantIdGenerator` and `BuiltinIdGenerator` require no
database driver. Generators supply candidate identifiers. The registry enforces
uniqueness during registration.

`persistent_registry::CentralRegistry` is available without a database driver.
Applications can use it in generic bounds such as `R: CentralRegistry`. The
contract is sealed, and its package-managed persistent implementations require
database support. Applications can implement `TenantRegistry` for their own
lookup integrations. Registry access grants no tenant admission. Durable
admission requires database support and separate tenant authorization.

`persistent_registry::SqliteRegistry::create_sqlite(&verifier, path)` creates a new dedicated file under authorized central scope; `open_sqlite` reopens it without migration. Keep paths and files trusted and separate from tenant DBs. The registry supports explicit `create`, `get`, `list`, `replace_metadata`, `rotate`, `retire` and `verify_current` operations. The last three mutations use the returned record's opaque `revision()`; stale or foreign revisions fail. Retiring keeps a tombstone and excludes the record from active `TenantRegistry` lookup. `TenantMetadata` is validated nonsecret JSON, and `create_generated` accepts a configured `BuiltinIdGenerator` or custom `TenantIdGenerator` with a bounded collision-attempt count and optional namespace.

This adapter's revisions are observations, not tenant authority. Existing local grants, resolver and resource guards remain process-local; use the opt-in durable path below for revision-fenced SQLite work. No file reassignment, deletion, restoration of an old snapshot or production cutover. See [ADR-003](../docs/adr/0003-durable-central-registry.md) and [ADR-004](../docs/adr/0004-durable-admission-and-drain.md). Schema v4 requires fresh laboratory files. Older files are rejected without migration.

### Central domain ownership

Inside the registry issuer's central scope, call `replace_domains(record.revision(), &["school.test", "alias.test"])`. The first name occupies the tenant's primary column. Additional names use separate rows. Pass an empty slice to release all names. `domains(revision)` returns the primary followed by sorted aliases. `resolve_domain(host)` returns an optional owner record for either form. Only bare ASCII DNS names with at least two labels and a nonnumeric final label are accepted. Supply no port, trailing dot, wildcard or URL. This API does no IDNA conversion or DNS verification.

Use `transfer_domain(host, source.revision(), target.revision())` after authorizing both targets. The first sorted alias replaces a transferred primary. An empty recipient adopts the name as primary. Otherwise the name becomes an alias. Retirement releases all names. All writers must use this adapter. SQLite serializes revision updates before checking both storage forms. A conflict or busy snapshot fails the transaction. Re-read and reauthorize before retrying.

A domain result is a point-in-time observation. Bind policy to that exact revision and reject changes before admission. Never authorize from the returned ID alone. Domain mutations rotate affected revisions under the existing lease rules. Already admitted effects may settle. There is no HTTP domain middleware, DNS proof, external cache invalidation or physical resource reassignment here.

## Durable tenant admission (experimental)

Trusted bootstrap creates an `Arc<SqliteRegistry>` and `DurableAuthority::new(issuer.clone(), registry.clone())`. Activate eligible local identities as before. Under that issuer's central grant, `authority.observe(&id).await` pins both revisions **before** application policy; only after authorization call `authority.authorize(candidate)`. Consume the non-cloneable grant with `durable::run_durable_tenant(grant, async { /* protected work */ Ok(()) })`. A newer registry revision denies old grants before the handler, even without invalidation delivery. `http::ResolveDurableTenant::new(authority, authorizer)` provides the corresponding Laravel route boundary.

Construct `TenantDatabases::sqlite_durable` or `sqlite_durable_writable` in the matching central scope using the same registry Arc. The immutable catalog pins revisions; rebuild it after rotation. Local-only catalogs cannot be used in durable scopes and durable catalogs require durable scope. Never expose the same physical files via local-only or unguarded APIs. Each protected native call obtains its own durable lease; rotation stops new old-revision admissions while admitted effects settle. Inspect `registry.drain_status(&id).await` in central scope. Normal completion releases leases; cancellation/error can leave quarantine records (including operation records independent of execution). New revision work is blocked until older leases settle; no TTL or forced release. Do not retry uncertain writes blindly or reassign files. For offline recovery see [ADR-005](../docs/adr/0005-offline-reconciliation.md).

## Laravel Rust routes

Implement `http::TenantAuthorizer` with the application's central authentication and tenant access policy. It runs in central scope and receives the request and the candidate identifier from the matched route. The candidate comes from exactly one `{tenant}` route parameter. `ResolveTenant` pins the active generation before policy evaluation, checks policy before registry lookup, and issues a grant only if the same incarnation remains active. It enters tenant scope for downstream middleware, handler dependencies and the handler after both checks succeed.

```rust
routing.routes(move |routes| {
    routes
        .prefix("/schools/{tenant}")
        .middleware(ResolveTenant::new(issuer, registry, authorizer))
        .group(|routes| {
            routes.get("/records", records);
        });
});
```

Attach the resolver before middleware that needs tenant scope. Laravel Rust runs global middleware and the built-in `web` and `api` stacks before route-specific middleware. Register tenant stacks with `routing.routes` when middleware such as tenant-local sessions must run after the resolver. Public routes can be registered outside the tenant group.

Missing or invalid identifiers, unknown tenants and denied requests receive a `404`. A registry outage receives a `503`. The resolver marks tenant route responses `Cache-Control: no-store` because their contents depend on the caller. Policy errors use Laravel's error handling. The scope lasts through creation of the response. Tenancy for streamed response bodies and detached work requires a separate execution boundary.

## Tenant database access

### PostgreSQL database-per-tenant lab

Enable `postgres` to use `TenantDatabases::postgres_durable`. It uses Laravel's native PostgreSQL driver with the SQLite central registry for durable leases. Under the registry issuer's central grant, supply one typed `PostgresOptions` per active tenant. This slice accepts a single TCP endpoint with distinct database names and login roles. The application supplies trusted options and keeps the mapping stable across catalogs. Use VerifyFull with the appropriate trust roots outside a loopback lab.

An administrator provisions each database and schema separately and grants its runtime role only the required table privileges and connection rights. Remove public connection rights to protected and maintenance databases. Use dedicated runtime logins without elevated roles or cross-tenant memberships. The lab fixture is an example of these grants. [Fixture SQL](../tests/support/postgres_lab.sql)

Use `DurableAuthority` and `run_durable_tenant` with the same registry handle. The catalog holds its own native manager and exposes the same checked `find`, `insert`, `update_text`, `delete` and transaction callback API as SQLite. The compatibility constructor limits each tenant pool to two connections. Use `postgres_durable_with_limits` to bound the total configured pool size within a single catalog. The durable lease spans native finalization. Rotation denies new operations from the old revision, and cancellation preserves an uncertain lease. Inspect actual effects and drain state before maintenance. The SQLite-specific offline reconciliation procedure's tenant file assumptions do not establish recovery for PostgreSQL.

Run `cargo test --locked --features postgres --test postgres_isolation` with `TENANCY_POSTGRES_PORT` pointing to a disposable PostgreSQL 18.7 service initialized with the fixture SQL. The database-per-tenant test reads and writes overlapping keys, checks the server's cross-database connection restrictions, rejects a failed checkout, and observes transaction rollback independently while the stale lease remains quarantined. This is partial evidence for DB-01/05/13/21/22 and SEC-02/05/07. See offline provisioning below for the database lifecycle and the options for using a physical reader endpoint.

### PostgreSQL schema-per-tenant lab

Use `TenantDatabases::postgres_schema_durable` with distinct, trusted schema names and dedicated login roles in one database. Provision schemas as a separate administrator. Grant runtime logins schema usage and only the table privileges they need. Revoke public schema access and temporary object creation. Runtime roles must have no cross-tenant grants, schema ownership, or elevated memberships. The catalog validates its mappings. PostgreSQL grants enforce isolation even if a session changes its search path.

The checked adapter sets a transaction-local path on the pinned native session before accessing tenant tables. It places `pg_catalog` first and `pg_temp` last. Every checked read, write and nested transaction sets the path again, including on reuse of a pooled connection. Use trusted table and column names. The PostgreSQL 18.7 lab test covers overlapping keys, qualified and unqualified operations, changed search paths and reuse of the same backend after path drift. This is scoped DB-06 evidence for pre-provisioned schema mappings.

### MySQL and MariaDB catalogs

Enable `mysql` and use `TenantDatabases::mysql_durable` with `MySqlFlavor::MySql` or `MySqlFlavor::MariaDb`, validated `MySqlOptions` and a `ServerPoolLimits` budget. Choose a separate database and restricted account per tenant. Use certificate and hostname verification for remote connections. The package accepts plaintext only on a numeric loopback address in a lab. Configure the actual privilege boundary on the server.

Each catalog reserves its full per-tenant pool ceiling for every configured name. Include every running instance and overlapping generation when budgeting server connections. Native pool timeouts bound checkout waits and the idle reaper closes only idle connections. An error during a leased operation can leave a durable quarantine, including for a failed checkout. Reconcile before changing ownership. Rotate the durable revision to invalidate the catalog, then rebuild with the new password after drain. Credentials also need server-side rotation. Existing server sessions may survive a password change.

### Checked models, cursor reads and replicas

Use `TenantConnection::load_model::<M>(key)` with a Laravel model whose metadata names an application table and key. It returns a checked snapshot with typed field reads, bounded child loads through a declared foreign key, text updates and delete. The wrapper keeps the original catalog binding. A model explicitly bound to a framework-wide connection is rejected. Native facade models and transactions can resolve through the global manager, so keep their handles out of tenant code.

Use `TenantConnection::visit` for ordered native cursor reads. Await each callback in the enclosing tenant execution. Catalog operations inside a callback are denied while the cursor holds its session. A durable lease covers the cursor and callback through completion. Cancellation or an unconfirmed result requires review before replacement admission. Long-lived HTTP responses and detached tasks still require their own tenant authorization.

For physical replicas, use `postgres_durable_with_reader` or `mysql_durable_with_reader` with a validated `ReadEndpoint`. Ordinary reads use the declared reader. The writer handles all transactions and their reads, and a failed reader does not fall back to the writer. Expect replication lag between transactions. Use writer-only catalogs with explicit limits when tenants use different primary endpoints. Their pool budgets account for every writer and reader and reserve each configured endpoint's ceiling.

### Offline provisioning and maintenance

Use a separate trusted maintenance process against the same SQLite registry with all durable workers stopped. Authenticate the operator and use the registry's central grant. For a server, keep an immutable `ServerAllocation` per tenant with a unique database component, dedicated runtime login and opaque allocation UUID. Pass the independent admin login and dedicated naming prefix/suffix to `PostgresProvisioner` or `MySqlProvisioner`. Use `prepare_runtime_login` to create a disabled account and `grant_runtime_tables` for application tables. Install credentials and enable the account through an independently authorized administrative path after checking its grants. Keep admin principals out of runtime catalogs.

- PostgreSQL creates a disabled database from `template0` or a dedicated, audited template, then atomically installs its ownership comment, restricted connection rights and readiness. Remove public connection rights on other protected and control databases independently. Deletion requires the exact retired revision, a matching owner comment and no unresolved lease or live server session.
- MySQL and MariaDB reserve `tenancy_lab_allocation` for the administrator. Grant the runtime account rights table by table. Deletion verifies the ownership marker, locks the single dedicated account at `%` and requires visibility into all server sessions. It waits for an explicit retry after unclosed sessions drain. Keep unrelated admins and clients offline throughout this process. The account stays locked.
- Provide ordered `maintenance::Migration` and named `Seeder` callbacks running on the supplied native transaction. SQLite supports an exact nonempty tenant selection or explicit catalog-wide selection. Server provisioners accept one exact allocation revision or a selection of current revisions. An explicit all-active selection uses the provisioner’s configured allocations. Preview reports changes without applying them. Rollback and fresh require `ConfirmDestructive`. Fresh reverses and reapplies declared migrations, and clears their seed history. It does not discover or remove unmanaged objects. Make fresh down steps clear any seeded data whose seeder may run again.
- SQLite and PostgreSQL commit transactional changes with their tenant-tagged history. MySQL and MariaDB DDL may commit early. Those engines lock the runtime login and write a pending marker before executing changes. Failure leaves the database and login fenced for external inspection. Review physical schema, seed effects and ledger before repairing the pending marker. Never clear it or unlock the role blindly after an ambiguous result. A successful maintenance apply leaves unlocking to the operator.
- A durable grant issued with `DurableAuthority::authorize_with_registry_read` explicitly allows `SqliteRegistry::read_authorized_tenant`. The active tenant can read its own exact revision through that bound registry. General registry and central mutation APIs still require independently authorized central execution.

Call `SqliteRegistry::install_database_events` in central scope to opt into durable operation receipts. Supply an application operation UUID to each recorded provision, maintenance or delete call and reuse it for retries of that exact action and revision. Query `database_events` under authorized central scope. A confirmed receipt short-circuits replay. A pending or unconfirmed receipt blocks admission and further operations for that allocation. Stop workers, verify the physical outcome, retain incident evidence, then review the exact receipt. SQLite central schema maintenance and the application-managed provisioning contract use the same authority and worker boundary.

See the [Phase 3a evidence index](../docs/PHASE_3A.md) for the tested scope and remaining acceptance rows.

## Shared PostgreSQL rows with the legacy constructor

With the existing `postgres` feature, register `SharedPostgresDatabases::new` under the durable registry's own central grant. Provide a dedicated native `PostgresOptions` login per canonical tenant, all on the same database and endpoint, and an explicit allowlist of ordinary tables in the public schema. The role assignment must remain stable across catalogs and credential rotation. See [ADR-006](../docs/adr/0006-shared-postgres-role-boundary.md) for the role boundary.

The checked connection supports `find` and `update_text` for integer local IDs and the mandatory text column `tenant_role`. It explicitly binds the login role in each predicate; the database must constrain uniqueness to (tenant_role, id). It refuses owner or local-ID mutation, unlisted tables, wrong and stale scopes, and tables lacking enabled and forced RLS. Every checked transaction verifies the logged-in role has no elevated attributes or role memberships and sets the marker locally on the same native transaction. No native connection or raw SQL API is exposed.

The [synthetic PostgreSQL fixture](../tests/support/postgres_lab.sql) declares matching RLS policies with both visibility and write checks, pre-provisioned runtime roles and no public connect, creation or temporary-table rights for the shared database. Applications must independently audit the actual policy expressions, grants, table and role ownership, triggers and other executable objects; this slice cannot prove arbitrary schema coverage. A login can set its own custom marker; the immutable login role and package authorization boundary are essential. Never expose tenant credentials to untrusted clients.

Run `cargo test --locked --features postgres --test postgres_shared` against the disposable fixture for direct-row access, role and marker checks, canonical key collisions, and durable cancellation and drain. Use `SharedPostgresDatabases::with_schema` for declared relations, CRUD, validation, and read-only global tables. [Phase 3b evidence](../docs/PHASE_3B.md#verification)

### SQLite catalogs

`TenantDatabases::sqlite_memory` opens independent ephemeral stores for
synthetic tests and other process-local use. Call it under the issuer's central
grant with an initializer that creates and seeds each fresh store in its native
transaction. The initializer is trusted application setup. Do not attach
another database or leave session state in the initializer. Each tenant gets
one private connection with shared cache disabled. The normal checked catalog
API applies after initialization. Dropping the catalog and its handles discards
the data. These stores use local scope and generation checks. Use a file-backed
catalog for durable admission.

For an offline checkpoint of a retired tenant, prepare its writable durable
SQLite catalog before retirement. From the registry's central scope, pass the
exact retired revision to `checkpoint_retired_sqlite` after stopping workers
and reconciling any outstanding leases. It takes the exclusive worker lock,
requires a drained tombstone, and asks SQLite to checkpoint and close the
catalog's bound file. SQLite owns sidecar removal. Keep trusted files stable
and stop any external users of the database during maintenance.

Build one `database::TenantDatabases` catalog from trusted configuration with a tenant ID, connection name and existing SQLite file for each active tenant. The two local-only constructors take `&AuthorityVerifier` as their first argument and bind each entry to the current incarnation. The catalog rejects two entries within that catalog that refer to the same physical file, including through hard links. Trusted bootstrap must not register the same physical database for different owners across catalogs or authorities. Keep file paths stable for the lifetime of the catalog and keep the files out of the application's ordinary Laravel database configuration. Share the catalog with route handlers that run after `ResolveTenant`.

`current()` selects the active tenant's connection. `connection(name)` checks the explicit name against the active tenant. Both return a `TenantConnection` that rechecks issuer, generation and scope at execution, including when retained between requests. Reusing a handle in a fresh authorized scope of the same generation is supported; a retired or rotated entry is stale, and a foreign authority cannot access it. Use `find::<Record>("records", id)` with a Laravel `db::FromRow` type to read by integer ID. `transaction` runs a callback with the same checked read handle in a native transaction. Nested calls use native savepoints.

Use `TenantDatabases::sqlite` for read-only access and `TenantDatabases::sqlite_writable` to allow writes. With a writable catalog, `update_text(table, id, column, value)` sets one text column by integer ID and returns the affected row count. Pass trusted table and column names and use a unique `id` column. The update runs in a guarded transaction and uses a savepoint when called inside a transaction callback. That outer callback controls when the update commits.

The catalog uses a private Laravel database manager. Raw SQL, native handles, streaming cursors, and manual transaction control are outside this API. A canceled or revoked callback before root finalization can roll back. On callback success the adapter rechecks ownership before permitting commit dispatch; Laravel performs root commit in a separate task, so cancellation or a stale error after dispatch does not prove that no write occurred. Reconcile uncertain outcomes and do not reassign live files, retry blindly or claim a completed drain.

## Responsibilities

| Responsibility | Intended behavior |
|---|---|
| Tenant identity and contracts | Represent a stable tenant identifier and expose only the tenant information necessary to execute safely. Keep identity distinct from authority. |
| Registry and tenant management | Find and manage tenant records through a central registry; leave persistence and application-specific tenant attributes extensible. |
| Execution context | Distinguish explicit central execution from tenant execution. Bind immutable tenant state to the appropriate asynchronous operation, not a mutable global current tenant. Missing or conflicting scope must fail securely. |
| Lifecycle | Initialize and terminate a tenant scope deterministically; restore prior context after success, error or cancellation. Define how lifecycle notifications and resource setup are coordinated. |
| Identification | Resolve a tenant from supported request or explicit inputs; reject ambiguous or invalid identity and keep authorization distinct from lookup. |
| Framework integration and bootstrapping | Integrate via documented Laravel Rust extension points, with composable resource setup and cleanup where required. |

Persistence, additional identification strategies, lifecycle extensions and framework bootstrapping remain planned responsibilities.

## Later functionality

Additional database strategies and writes, migrations and provisioning; cache/Redis, sessions, storage, queues and background tasks; route and domain handling; maintenance, synchronization and remaining parity features. Use the [research report](../docs/research/Rust_Tenancy_Technical_Research_Report.md) to check scope.

## Boundaries

- The core tenancy concepts must not depend on one database or request identification strategy.
- Laravel Rust is the first integration target; no extra web-framework adapters are needed now.
- Do not implement a second ORM or copy PHP APIs mechanically.
- Do not substitute default connection selection for authorization or tenant isolation.
- Prefer small, explicit public APIs. Internal module boundaries should follow the evolving design, not speculative abstractions.

Add public API documentation and tests as resource behavior is introduced.

### Tenant and domain notifications (CTX-09)

Register native Laravel listeners with `Application::configure().with_events(...)`
for typed tenant, domain and execution events. See the [tenancy events guide](../docs/EVENTS.md)
for payloads, dispatch order and listener examples.

For per-writer callbacks, install `SqliteRegistry::with_observer` once on each trusted writer before sharing it. The callback receives `Stage::Before` for a proposed mutation and `Stage::Committed` via Laravel's outermost transaction after-commit hook. A failed attempt may have a Before event only. Never use Before for an irreversible effect. A generated-ID collision may produce another attempt. Concurrent mutations can deliver committed batches out of database commit order, even on the same registry handle. Laravel returns the connection to the pool before running after-commit callbacks. Delivery is best effort, with no event retry or durable delivery. A crash can lose a committed notification. Do not replay the mutation on listener failure.

Tenant events carry the ID, proposed revision and mutation kind, without metadata or credentials. Retirement is the logical delete. Domain events give normalized names and old/new owners with primary flags. Absence on either side denotes creation or deletion. A transfer is one ownership change. Events within a batch follow tenant then lexical domain order, with all Before calls preceding any Committed calls. Unchanged bindings produce no domain events.

Observers must be fast, nonblocking, non-panicking and independent of ambient authority. Native finalization can outlive a canceled caller and run in a separate task. Observations confer no access. Do not log raw event payloads.

### Reviewable administrative denials

After authenticating an operator and authorizing the action, trusted policy may use `Authority::grant_central_for` with a nonzero, opaque actor reference. Keep external identity mappings private. The ordinary central grant has no actor reference. `Authority::audit_entries` returns the newest 256 unsuccessful local tenant lifecycle, registry administration and catalog setup attempts for that issuer. Local lifecycle methods retain the ambient actor reference when called under the same issuer’s attributed central grant. Calling without a scope records a missing actor. Transfers tag both targets. Store and catalog setup have no single tenant target. Capability holders can correlate opaque tags via `audit_tag`. Tags are randomized per issuer, may collide and must never grant access. No path, host, metadata, SQL, grant token or error payload is retained in these entries.

Distinguish rejection from interrupted or unconfirmed work. Never infer rollback from an error. This bounded in-memory buffer is diagnostic only and resets at process exit. It does not capture surrounding application policy decisions or supersede durable incident records. Avoid logging raw database errors. Production retention, export and credential management remain application responsibilities.

### Refreshing a tenant and using custom domains

Under the issuer's central grant, call `DurableAuthority::observe_record(&record)` for a previously read record or `observe_domain_model(&domain, namespace)` for a trusted application mapping. The former compares the exact revision and store. The latter checks normalized ownership against the model key and then rechecks the revision. Authorize the resulting candidate through application policy before calling `authorize`. A rotation or transfer between observation and consumption invalidates the grant. Re-read and authorize afresh after a change.

A local same-tenant entry consumes another current grant and restores the outer scope. It cannot replace a stale parent. End the old scope before changing generations, switching between tenants or refreshing a durable execution. Nested durable admission is rejected. `current_tenant()` returns a result and fails outside a fresh tenant scope. Never convert a missing scope into central access.

Laravel context clones can share mutable values and memo storage. Keep tenancy authority in the package scope. Never put sensitive tenant state in a shared unkeyed memo or grant access from a trace tag. For non-sensitive diagnostics explicitly key by canonical identity. A spawned task starts without package authority even if the application context follows it. Independently authorize each task.

## Storage-independent use

Disable the compatibility default with `default-features = false` on the dependency. The `sqlite` feature adds the Phase 1 persistent registry, durable catalogs and their HTTP adapter. The scope, identification and application contracts require no SQL driver. Enabling an application driver does not activate the package's SQLite adapter.

### Private central attributes

Create `secrets::Vault` with the registry issuer's verifier and dedicated Laravel AES-256-GCM key material. Authorize the target under central scope, then call `seal` with its canonical ID and either `Field::Attributes` or `Field::CredentialReference`. Store only the ciphertext in an application-owned central column. Never put private attributes in plaintext metadata, task payloads or logs. Use a distinct key per trust boundary. The caller controls retention, key custody, field validation, version checks and access policy.

For rotation, supply the new key first and temporarily allow the previous key. Rewrite each value with `rewrap` using the store's compare-and-swap operation, verify all records and remove the previous key. The protected purpose and owner prevent cross-field and cross-tenant substitution. Encryption alone cannot detect replay of an older value for the same owner. Plaintext requires explicit exposure and does not implement serialization.

### Execution lifecycle

Build a `lifecycle::Pipeline` with the issuer's verifier and an ordered list of application bootstrappers. A bootstrapper declares a unique name, prior dependencies and tenant selection. Selection is checked before any startup. Preparation must have no effects. Each fresh execution owns a separate activation, pushed before its asynchronous start. The synchronous revert consumes that activation, including when start fails or is canceled. It must be safe after partial setup, avoid blocking and use only already-owned cleanup capabilities. Never require ambient authority during Drop.

Initialization, per-step startup, readiness, failure or cancellation, ending, reverse reversion and end notifications are local and synchronous. A failed event cannot skip cleanup. Revert failure or panic quarantines that step for subsequent starts in the pipeline. Already active requests remain responsible for their own cleanup. Surface errors on ordinary completion and inspect quarantine after cancellation. Rebuild only after explicit reconciliation. Resources requiring asynchronous shutdown need a separate drain protocol and are outside this extension contract.

## Early HTTP identification

Use a dedicated application with global [Ingress](identification/mod.rs) before any route matching, service resolution or tenant-sensitive middleware. See the [executable example](../tests/identification.rs). Declare each path in both Laravel and the static allowlist. A declaration covers all HTTP methods on that path. Authenticate and authorize the actual method and intended action in policy, including any method overrides. Avoid method overrides, catchalls, URI changes ahead of ingress, static files containing protected data and undeclared host-specific routes. Do not combine this with the older matched-route resolver.

Serve `strict_router(app)` on the dedicated listener. It rejects raw forwarding headers before Laravel applies its proxy filtering. The provider prepends ingress during registration. Add tenant-sensitive global middleware with `append` and place tenant route middleware in downstream stacks. Laravel applies application registration callbacks after providers, so a later global `prepend` can run before ingress. Reserve that position for tenant-neutral middleware and check the effective order when changing the middleware configuration. The [served-router tests](../tests/automatic.rs) exercise scope entry, raw header rejection, and failed startup through this configuration.

Use exact ASCII DNS hosts without ports, lowercase configuration, explicit central hosts and independent shared entry hosts. Configure Laravel's trusted hosts too. Laravel 0.6 removes untrusted forwarding headers before middleware. Such a header cannot change the selected tenant. To reject *presence* even with an otherwise authorized direct host, serve the booted router returned by `identification::strict_router(app).await?` or reject those headers at an equivalent perimeter. Ingress rejects surviving forwarding fields. No proxy-derived identity. The path grammar accepts only literal ASCII token segments and one optional whole-segment parameter in the pattern. Stripping changes the matched route while Laravel preserves the original request URI for the client-facing URL.

Every selected tenant input is mandatory and must agree. Supplied but disabled tenant fields and Origin fail closed. Origin requires an exact listed HTTPS origin, trusted full domain lookup and independent membership. Query names are simple identifiers. Only enabled static lookup columns and relations are allowed. Return an exact projection and discard unrelated data. The example's membership header and synthetic catalog are test fixtures only.

The application owns the trusted Directory and Policy. Resolve against authoritative state, use parameter binding, enforce uniqueness and change revision on reassignment. Atomically revalidate every hint, active incarnation and projection when issuing the permit, including both alternatives for Either. Fence changes until permit drop, including cancellation. Make lookup and policy cancellation-safe. The timeout bounds cooperative resolution and admission. A permit covers execution through response construction and cleanup. Streams, detached work and response polling after return need independent authorization and cannot retain tenant resources. No cross-process isolation is implied by the in-memory fixtures.

## Install on Laravel Rust 0.7.0

1. Add this private checkout as a path dependency with `default-features = false`. Use `laravel = { package = "laravel-rust", version = "=0.7.0", default-features = false }`. The application chooses its own driver. The optional `native-schema` feature exposes Laravel schema operations and requires the application to enable a compatible Laravel driver. This repository's compatibility default also selects SQLite.
2. Construct an issuer and pipeline for the same authority. Build a validated Gateway with the trusted directory, policy and route declarations described above. Propagate configuration errors at startup. Register `TenancyProvider::new(gateway, central_store)` through `.with_providers(move |providers| { providers.add(provider); })`. Configure Laravel host trust, mount routes and boot before serving. Keep application feature hooks free of schema changes. Each enabled named hook runs once during application boot. Duplicate names block boot before hooks run.
3. Implement CentralSchema against an explicitly chosen central store. Authenticate an operator separately in authorize. Verify actual schema, types, nullability, primary key and migration ownership, rejecting incompatible layouts. Serialize maintenance with an exclusive lock. Under that lock recheck the expected layout and execute one migration step. The optional native builder accepts only a trusted central schema handle supplied by your adapter. Laravel documents implicit DDL commits on MySQL and MariaDB. Recover an interrupted deployment by inspecting its shape before continuing.
4. In a maintenance window run the application's console command `tenancy:install` (for a Cargo application, `cargo run --locked -- tenancy:install`). It creates the central tenancy_fields table with a canonical binary tenant_id key and nullable encrypted attributes, then adds nullable encrypted credential_ref. Repeat runs inspect V2 without further writes. Only persist Vault envelopes. Keep this separate from the Phase 1 registry file format and never reuse retired keys with old private fields. Do not serve protected operations until your adapter verifies readiness.

The [provider tests](../tests/provider.rs) include a minimal registration, an in-memory control and an isolated native migration fixture. Their operator grant is synthetic. They grant no deployment approval.


## Declared shared PostgreSQL models

Enable the `postgres` feature. Trusted central code constructs `SharedSchema::new([SharedTable::direct("schools", "account_role"), SharedTable::child("pupils", "school_role", "schools", "school_id"), SharedTable::global_read_only("curricula")])` and uses `SharedPostgresDatabases::with_schema` with the authorized registry and separate restricted role bindings. Provision the ordinary tables, grants and compound keys first; review and apply `policy_statements()` as the migration principal. Never pass that principal to the runtime catalog. Inside fresh durable tenant execution, use the checked connection's `find`, `insert`, `upsert`, `update_fields`, `delete`, `children_for`, `exists_id`, `is_unique_text` and `find_global`. The insert automatically supplies the declared owner; a child requires its local parent id. Validation is advisory, and the physical compound unique constraint arbitrates concurrent writes. Read-only global lookups cannot be used as an escape hatch for declared owned rows. See [the accepted lab scope](../docs/PHASE_3B.md#owner-sign-off).

## Standalone ID-only queue

The [Phase 4 integration guide](../docs/PHASE_4.md) describes the dedicated SQLite transport, tenant bootstrap, ordered listeners, resource stores, file access and session middleware. The [two-worker fixture](../tests/durable_admission/sqlite_workers.rs) shows how to construct and register the guarded driver.

With the `sqlite` feature, `queue::IdQueue` runs registered operations through Laravel Rust's worker on a dedicated connection and queue. Its transport uses the public Laravel `Driver` interface. The built-in database queue driver constructor is private in Laravel Rust 0.7.0.

1. Construct an `IdQueue` with your `DurableAuthority`, dedicated `QueueKeys`, connection name and queue name. Register stable operation names with `JobScope::Tenant` or `JobScope::Central`. Register only operations your application authorizes its dispatch call sites to request. Enforce application-specific authorization in the handler.
2. Under the matching central grant, run `IdQueue::install()` against the registry once. Install the chosen transport and Laravel failed-job storage separately. Producers and workers must share the registry database and a consistent clock.
3. Register your transport as a Laravel custom driver. Wrap it with `service.guard(driver)` before returning it from the driver factory, and bind the same `Arc<IdQueue>` with `app.instance(service.clone())`. Configure every consumer of the dedicated queue to use this guarded connection. The driver must preserve payloads, job IDs and reservation attempt counts across releases.
4. Call `dispatch_tenant(operation, ids, lifetime)` in a durable tenant scope, or `dispatch_central(operation, ids, lifetime)` under the matching central grant. Model lookup belongs inside the handler. The identifiers are typed `TenantId` values, encoded canonically, with at most 16 per dispatch. The handler receives the authenticated dispatch ID for idempotency.
5. Run `queue:work <connection> --queue=<queue>`. The worker restores the envelope wrapper after the guard checks its payload. The wrapper rechecks expiry, authorization and tenant revision before the handler. The queue is dedicated to standalone jobs and rejects native job types and embedded workflow metadata.

Use a dedicated key from the application secret store. Deploy the new verification key to every worker before producers switch their active key. Keep the old key only until the configured UTC cutoff and account for delays and retries. For revocation, remove the key from configuration and replace workers using the old configuration.

Replay protection stores one claim per accepted dispatch in the central registry. The wrapper permits up to two attempts, and a retry requires a settled handler error followed by release through the guard. An interrupted or ambiguously settled attempt remains closed to replay. Make effects idempotent by dispatch ID if a handler can fail after committing them. Replay records are retained, so account for registry growth. When restoring a registry backup that may omit claims, revoke keys used to seal pre-restore envelopes before resuming workers.

The [worker integration test](../tests/durable_admission/worker_boundary.rs) shows the full producer and consumer wiring with a synthetic driver. Run it with `cargo test --locked --test durable_admission standalone_queue_api_guards_reservations_and_replays_across_workers`.
