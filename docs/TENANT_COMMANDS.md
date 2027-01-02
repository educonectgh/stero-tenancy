# Tenant commands

In a trusted application root, run `stero-tenancy list` or
`stero-tenancy tenancy:migrate --preview`. The launcher uses
`cargo run --locked` so project commands inherit the application's Cargo
configuration, provider, enabled features and authorization. Cargo may print
build diagnostics on stderr. The host needs a current Cargo.lock and a default
binary. Listing and help can compile and boot the application. Never run them
in an untrusted checkout.

Use `stero-tenancy tenancy:install` for source publication and
`stero-tenancy tenancy:install --app` for protected registry installation.
Register the generated provider once. The source installer publishes files.
Run the app's `migrate` on Laravel's default connection (or `migrate --database NAME` for an explicit central override) and then run
`stero-tenancy tenancy:install --app` as the authorized operator to initialize
or verify the protected native registry. Tenant access still requires
application authorization.

From a fresh Laravel Rust 0.7 application, [install the package](../installer/README.md).
Run `cargo run --locked -- list` to check registration without opening tenant databases.
The operator application supplies its trusted registry, allowed operators and
allocations through `src/config/tenancy.rs`. See the generated `docs/tenancy/application.md` for writer grants, migration targets and safe retries. Installation alone grants nobody access.

For `tenancy:run`, put SQLite targets in `reports.tenants`, typed server
targets in `reports.servers` and exact operator grants in `reports.permissions`.
The installer checks both lists for overlap with the central database.
See [configuration](TENANCY_CONFIG.md#authority-and-report-bindings).

| Command | Purpose |
| --- | --- |
| `tenancy:list --all` | List authorized active tenants. Use the printed ID for maintenance. |
| `tenancy:make-migration create_students_table --model` | Create a tenant migration and model without changing a database. |
| `tenancy:migrate --preview` | Preview the same eligible tenants as `--all`. |
| `tenancy:migrate` | Apply pending migrations across the authorized fleet. A denied target blocks the batch. |
| `tenancy:migrate --tenant school-a --preview` | Count pending files without writing. |
| `tenancy:migrate --tenant school-a` | Apply pending files on that allocation only. |
| `tenancy:seed --tenant school-a --preview` | Check outstanding application seeders. Omit `--preview` to apply. |
| `tenancy:fresh --tenant school-a --preview` | Preview a managed rebuild for a reversible manifest. Use `--confirm` to execute. |
| `tenancy:run --tenant school-a -- school:report` | Run an explicitly authorized application command with its configured tenant ID. |

Prefix each command with `cargo run --locked --` in a development checkout.
Repeat `--tenant` to select several tenants. Use `--all` only for a deliberate
selection of every eligible allocation. Each target has an independent result.
Inspect failures before resuming. A denied target stops authorization of the batch.

## Register Laravel tenant files

Keep the host's central migrations in `database/migrations/`. The generated
dedicated provider compiles the tenant directory separately. Laravel's directory
macro reads direct Rust files only. Never add this second set to the host's
`with_migrations`, or pass the central set to tenant maintenance.

```rust
laravel::db::migrations!(fn tenant_files = "database/migrations/tenant");
```

Keep Cargo's `cargo:rerun-if-changed=database/migrations` watch in the host build
script. A file such as `database/migrations/tenant/0001_create_classrooms.rs`
can use Laravel's ordinary migration signature.

```rust
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("classrooms", |table| {
        table.big_integer("id").primary();
    }).await
}
```

The generated provider passes this set to `installed_migrations`. For a custom
lifecycle pass `tenant_files()` as the tenant migration argument of the existing
`with_lifecycle`, `with_postgres_lifecycle` or `with_mysql_lifecycle` builder.
Use the MySQL builder with its matching flavor for MariaDB. No separate list
of up/down functions is needed. The operator must have activated each authorized
tenant in the same issuer used by the allocation registry. The command checks
the captured generation, the allocation, the operator policy and the maintenance
lock before running the files. Use dedicated active databases only.

The [example host policy](../installer/tests/support/schools.rs) and
[scaffold exercise](../installer/tests/support/consumer.rs) show the generated
provider extension, a two-school allocation and a report permission. The UID
and data in that exercise are synthetic. Use your own trusted application policy.

Configure the [central connection](TENANCY_CONFIG.md) and operator UID.
Run `migrate` on that connection then `stero-tenancy tenancy:install --app` to initialize the
protected native registry. The two-school fixture uses that same registry
for reports, HTTP requests and jobs.

## Compatibility and recovery

- Existing `tenancy:fleet` scripts retain their separator syntax and advanced
  operations. Short commands use the same operator policies, receipts and
  per-target exit behavior. There is no new rollback command.
- Native files run forward only. Publish a corrective migration to undo a
  change. Native mode rejects managed fresh and pending allocations. Laravel's
  whole-database fresh operation would remove the ownership table.
- Keep legacy reversible manifests for previously managed stores. Preserve
  migration basenames, applied files, ledgers and receipts. If the legacy
  directory exists, inspect all targets before moving any files. For files
  confirmed unapplied everywhere, preserve their names in the tenant directory.
  For applied or uncertain history, stop for a reviewed forward transition.
- Tenant history belongs to Laravel's `migrations` table. Runtime grants
  exclude this table. Audit existing roles for grants issued before this
  restriction, including grants inherited through other roles. The old maintenance
  ledger can retain seeder evidence. Conflicting migration history, missing
  files, duplicate entries or a compacted legacy checkpoint require review.
- A failure can follow a committed file on every driver. MySQL and MariaDB
  can also commit individual DDL statements. Inspect the tenant schema,
  history, pending markers and central receipt before reconciliation. Never
  clear markers manually or infer rollback from a command failure.
- The pinned 0.7.0 database component exposes `Migrator` and
  `MigrationsInternals` outside the stable facade. The adapter uses these
  version-specific APIs to preview and execute an explicit set without host
  schema dumps. Recheck them before upgrading the framework.

## Local verification

Run from the package root with disposable fixtures only.

```sh
cargo test --locked --test provider
cargo test --locked --test phase5a native_tenant_files
cargo test --locked --test phase5a fleet_lifecycle_commands
cargo test --locked --features installer --test install
```

For each server use a new isolated loopback instance with the existing
[fleet fixture credentials](../tests/support/fleet_lifecycle.rs). Each test
creates the same fixture names. Never point these tests at a shared server.
Set the corresponding `TENANCY_POSTGRES_PORT` or `TENANCY_MYSQL_PORT`.

```sh
cargo test --locked --features postgres --test postgres_isolation postgres_native_tenant_files -- --exact --ignored
TENANCY_MYSQL_FLAVOR=mysql cargo test --locked --features mysql --test mysql_isolation mysql_native_tenant_files -- --exact --ignored
TENANCY_MYSQL_FLAVOR=mariadb cargo test --locked --features mysql --test mysql_isolation mysql_native_tenant_files -- --exact --ignored
```

### Official application scaffold

Use an unpacked, clean [Laravel Rust v0.7.0 application](https://github.com/laravel/rust/tree/v0.7.0).
The test copies it into a temporary directory, adds this package as a path
dependency and runs the installer before adding the school policy. Run one
test at a time. The server fixtures require fresh loopback instances with
the synthetic admin password `fixture-admin` for `postgres` or `root`.
They create `school75_*` databases and roles. Dispose of the instances
after testing. Set the three port variables to your fixture ports.

```sh
export TENANCY_SCAFFOLD="$PWD/target/laravel75"
mkdir -p "$TENANCY_SCAFFOLD"
curl -fsSL https://github.com/laravel/rust/archive/refs/tags/v0.7.0.tar.gz |
  tar -xz --strip-components=1 -C "$TENANCY_SCAFFOLD"
verify_scaffold() {
  TENANCY_DRIVER="$1" TENANCY_PORT="$2" cargo test --locked \
    --features installer --test install consumer::laravel_scaffold -- --ignored --exact
}
verify_scaffold sqlite ""
verify_scaffold postgres "$TENANCY_POSTGRES_PORT"
verify_scaffold mysql "$TENANCY_MYSQL_PORT"
verify_scaffold mariadb "$TENANCY_MARIADB_PORT"
```

The exercise checks command discovery, reinstalling after local edits,
central migrations, authorized field installation, two tenant allocations,
denied selection, preview, apply, repeat and a read-only report. The
[server fixture](../installer/tests/support/servers.rs) provisions a
dedicated report login with SELECT on school A's records. Its admin access,
UID policy and synthetic credentials are for disposable tests only.
