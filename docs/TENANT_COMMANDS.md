# Tenant commands

From a fresh Laravel Rust 0.7 application, [install the package](../installer/README.md).
Run `cargo run --locked -- list` to check registration without opening tenant databases.
The operator application supplies its trusted registry, allowed operators and
allocations. Installation alone grants nobody access.

| Command | Purpose |
| --- | --- |
| `tenancy:list --all` | List authorized active tenants. Use the printed ID for maintenance. |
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

Keep the host's central migrations in `database/migrations/`. Compile the tenant
directory separately in the trusted operator application. Laravel's directory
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

Pass `tenant_files()` as the tenant migration argument of the existing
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

Ordinary central `migrate`, authorized application `tenancy:install` for
`tenancy_fields`, and registry initialization remain separate. Reconcile
central publication with #69 and configuration resolution with #71. Until
then the current base stages the central registry templates separately
and requires an explicit central connection. Never enable a second authority.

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
- Tenant history belongs to Laravel's `migrations` table. The old maintenance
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
cargo test --locked --manifest-path installer/Cargo.toml --test install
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

The generated application exercise is SQLite. Server cases use the actual
console provider and the engine-specific provisioners. They do not establish
fresh scaffold parity on those engines. Repeat the complete consumer workflow
with the integrated central changes before release.
