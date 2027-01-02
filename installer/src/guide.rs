pub const APPLICATION: &str = r#"## Provider and configuration

`src/providers/tenant_service_provider.rs` registers one application provider. For dedicated
databases it compiles the tenant migration directory separately and binds the lazy
`app` fleet. Keep the matching `Facility::Fleet` selection in `src/config/tenancy.rs`.
Put trusted connection names, operator grants, allocations and identification settings
in that config's `configure` function before `config.set(tenancy)`. PostgreSQL schema
mode uses the schema factory and needs its own maintenance implementation.

## Central setup

1. Keep Laravel's existing default database. To override it, set
   `TENANCY_CENTRAL_CONNECTION` to a named Laravel connection. Verify the target,
   login and verified TLS. Run `cargo run --locked -- migrate:status` and review
   the central migrations before `cargo run --locked -- migrate`. Append
   `--database NAME` to both commands for an override. Stop on existing conflicting
   tables or uncertain migration history. Never edit tenancy_meta.
2. For servers, configure a separate restricted login on **that same database**.
   Set `TENANCY_WRITER_CONNECTION` to its Laravel connection name. See below.
3. Set `TENANCY_PROTECTION_DIRECTORY` to persistent private storage on the trusted
   Linux host. Secure its parent (0700). Only for first enrollment leave the final
   directory absent. Use a private existing 0600 file for central SQLite.
4. Verify the authorized operator with `id -u`. Set
   `tenancy.installation.install_uids` to the explicitly approved numeric UIDs.
   Leave it empty outside the enrollment context. Stop competing writers, verify
   the inventory and run `stero-tenancy tenancy:install --app`. On an enrolled
   registry this verifies existing state. Never delete, replace or recreate
   protection for an existing database. Preserve both for offline recovery.

### PostgreSQL writer

Have a DBA review the impact on other users first. PostgreSQL inherits TEMP
from PUBLIC by default. Regrant required privileges individually to other
application roles. In psql on the existing application database, substitute the
actual database name. Use a fresh non-owner login without memberships.

```sql
SELECT current_database(), current_user;
CREATE ROLE tenancy_writer LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
\password tenancy_writer
REVOKE TEMPORARY, CREATE ON DATABASE app_db FROM PUBLIC;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT CONNECT ON DATABASE app_db TO tenancy_writer;
GRANT USAGE ON SCHEMA public TO tenancy_writer;
GRANT SELECT, UPDATE(serial) ON public.tenancy_meta TO tenancy_writer;
GRANT SELECT, INSERT, UPDATE, DELETE ON
  public.tenants, public.domains, public.tenancy_native_leases,
  public.tenancy_native_pending, public.tenancy_native_maintenance,
  public.tenancy_native_receipts, public.tenancy_queue_dispatches,
  public.tenancy_queue_unique, public.tenancy_queue_steps,
  public.tenancy_sync_master, public.tenancy_sync_links, public.tenancy_sync_events,
  public.tenancy_sync_claims, public.tenancy_sync_failures TO tenancy_writer;
```

Connect as the writer and verify the same database, expected user and results
`false, false, false, true, false` for the privilege checks below.

```sql
SELECT current_database(), current_user,
  has_database_privilege(current_database(), 'TEMP'),
  has_database_privilege(current_database(), 'CREATE'),
  has_schema_privilege('public', 'CREATE'),
  has_column_privilege('public.tenancy_meta', 'serial', 'UPDATE'),
  has_table_privilege('public.tenancy_meta', 'UPDATE');
```

Use protected Laravel connection definitions. For example, with
`TENANCY_WRITER_CONNECTION=registry_writer`, add the following to `configure`.
Inject the URLs from protected storage with verified TLS and distinct logins.
Never put passwords in the source, installation record, tenant metadata or logs.

```rust
use laravel::config::database::ConnectionConfig;
if let Some(url) = _env.get::<String>("REGISTRY_WRITER_URL") {
    config.database.add_connection("registry_writer", ConnectionConfig::new(url));
}
if let Some(url) = _env.get::<String>("TENANT_CONTROL_URL") {
    config.database.add_connection("maintenance", ConnectionConfig::new(url));
    tenancy.migrations.control_connection = Some("maintenance".into());
}
```

## Provisioning and preview

The control connection is independent of the central owner and writer. Point it
at the tenant server's control database. Keep its credentials in trusted operator
processes. For PostgreSQL, a trusted onboarding handler prepares a restricted
role per tenant and binds a permanent `ServerAllocation` to
`NativePostgresProvisioner::native`. In authorized central scope use
`NativePool::open`, `replenish` with a stable request UUID and `claim`.
The provisioner needs CREATEDB for creation. It creates the database with
connections disabled, restricts access and marks ownership before enabling
connections. Follow the application's readiness checks before serving traffic.
Use the same allocation, prefix, suffix and owner for maintenance.
Supply the runtime role's credentials separately through a secret manager and
grant only required application tables. The installer never creates passwords.
An application can retain an encrypted credential reference in its own protected
storage and resolve it during trusted startup. The native registry does not
populate a password or credential reference when creating a tenant.

For PostgreSQL or MySQL-family dedicated databases, add one target per approved
allocation in `configure`. The example expects protected settings for an
already provisioned tenant. Parse IDs using the application's identity policy.
Use immutable allocation UUIDs and a distinct operation UUID per tenant and
migration batch. Keep operation IDs stable across retries.

```rust
use stero_tenancy::{database::ServerAllocation, provider::MigrationTarget};
let required = |key: &str| _env.get::<String>(key).expect("missing approved tenant setting");
if let Some(key) = _env.get::<String>("APPROVED_TENANT") {
    let allocation = ServerAllocation {
        tenant: tenancy.identity.parse_id(&key).expect("invalid tenant"),
        database_component: required("TENANT_DATABASE_COMPONENT"),
        runtime_role: required("TENANT_RUNTIME_ROLE"),
        allocation_id: required("TENANT_ALLOCATION_ID").parse().expect("invalid allocation UUID"),
    };
    let mut target = MigrationTarget::server(allocation,
        required("TENANT_OPERATION_ID").parse().expect("invalid operation UUID"));
    if let Some(uid) = _env.get::<u32>("APPROVED_PREVIEW_UID") {
        target.preview_uids.push(uid);
    }
    tenancy.migrations.targets.push(target);
}
```

Database name = `tenancy.database.prefix` (default `tenant_`) + component +
`tenancy.database.suffix`. For SQLite set `tenancy.migrations.sqlite_directory`
to the private, absolute allocation directory and `sqlite_version` to its template
version. Use `MigrationTarget::sqlite(tenant_id, operation_uuid)` instead.
Keep grants in trusted, operator-controlled settings. Preview and application
require separate `preview_uids` and `apply_uids` per target. For active tenant
listing explicitly set `tenancy.migrations.list_uids`.

Run `stero-tenancy tenancy:migrate --help`, then
`stero-tenancy tenancy:migrate --preview` to check the configured set.
For a subset use `--tenant ID --preview` with the exact ID from an authorized
`stero-tenancy tenancy:list --all`. Preview never applies migrations.
The installer uses `TENANCY_MIGRATIONS_PATH` at publication time. Keep the
provider literal, config and build.rs directory watch in sync. Review histories
before changing paths. Source installation copies Laravel users and sessions
when present by default. Use `--copy-auth false` for central-only auth.
An explicit flag overrides the saved choice and TENANCY_COPY_AUTH.

## HTTP and custom routes

Keep the central Laravel router on its own listener. For domain routing set
`CENTRAL` and `BASE` in src/config/tenancy.rs, verify DNS ownership, then call
`tenancy_provider::setup::bind_verified_domains` in authorized central scope.
Supply the selected disk, session and queue inputs in the provider's
`setup::service_inputs` before starting HTTP. From trusted application startup,
pass the configured application's config,
allowed hosts and a factory implementing live `identification::Policy` to
`tenancy_provider::TenantServiceProvider::tenant_router`. For example, inside
the application module with your own policy and listener:

```rust
let router = tenancy_provider::TenantServiceProvider::tenant_router(
    app.config(), vec!["school.example.test".into()], || Membership,
).await?;
laravel::axum::serve(listener, router).await?;
```

Serve the returned strict router directly. Host identification finds a candidate.
Check the authenticated caller's current membership independently before tenant
scope is entered. Never authorize by host or a client-supplied membership header.
Verify GET / as a member returns "Welcome to your tenant". Repeat without
membership and with the central Host on this listener to verify denial.
GET / on the central listener must still serve the application's own welcome.

Add routes in `src/routes/tenant.rs` using `route.get("/orders", ...)` or
delegate to another module's `routes(route)`. Add each matching path to the
provider's `setup::http` plan. For a different layout declare the module
(e.g. `pub mod tenancy;` in src/routes/tenants/mod.rs and expose tenants
from routes), then replace `super::tenant_routes::routes` with
`crate::routes::tenants::tenancy::routes` in TenantServiceProvider.
Keep registration inside the guarded router. Path identification requires
a matching prefixed pattern and route. Header and query modes require ENTRY
and a live policy. Custom resolution requires an application resolver.

## Troubleshooting

| Symptom | Check and safe retry |
| --- | --- |
| Missing fleet binding | Check matching app selection in src/config/tenancy.rs and installed_migrations in src/providers/tenant_service_provider.rs. Rebuild and run stero-tenancy tenancy:migrate --preview. Reinstall preserves custom files. |
| Connection or TLS error | Verify Laravel DB_CONNECTION, DATABASE_URL or TENANCY_CENTRAL_CONNECTION and run cargo run --locked -- migrate:status on that connection. |
| Missing central tables | Review status and apply only pending central migrations via cargo run --locked -- migrate on the selected database. Then retry stero-tenancy tenancy:install --app. |
| Writer or permission failure | Check TENANCY_WRITER_CONNECTION and writer grants above. Verify the protected state before retrying stero-tenancy tenancy:install --app. |
| Enrollment denied | Check id -u and installation.install_uids in src/config/tenancy.rs. Only an authorized operator may retry stero-tenancy tenancy:install --app. |
| Missing protection | Check TENANCY_PROTECTION_DIRECTORY. Only enroll a fresh migrated registry with stero-tenancy tenancy:install --app. Stop for offline review if prior enrollment is possible. |
| Missing allocation or denied migration | Check migrations.control_connection, migrations.targets, allocation markers and preview_uids in src/config/tenancy.rs. Retry stero-tenancy tenancy:migrate --preview. |
"#;
