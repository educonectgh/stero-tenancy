# Usage examples

## Read-only tenant report

The [report host](tenant_report/main.rs) opens an installed SQLite V5 registry.
Use a disposable [application](../installer/README.md#secure-initialization)
with two active UUID tenants matching [the example config](tenant_report/config/tenancy.rs).
Set the report UID to the intended operator’s `id -u`. Set `SCHOOL_CENTRAL_DB`
and `SCHOOL_PROTECTION` to the absolute central file and protection directory.
For a self-contained fixture use `cargo test --locked --test configured_run`.

```sh
dir=$(mktemp -d)
export SCHOOL_A_DB="$dir/a.sqlite" SCHOOL_B_DB="$dir/b.sqlite"
sqlite3 "$SCHOOL_A_DB" "CREATE TABLE records(id INTEGER PRIMARY KEY, marker TEXT); INSERT INTO records VALUES(1, 'alpha');"
sqlite3 "$SCHOOL_B_DB" "CREATE TABLE records(id INTEGER PRIMARY KEY, marker TEXT); INSERT INTO records VALUES(1, 'beta');"
cargo run --locked --example tenant_report -- list
cargo run --locked --example tenant_report -- tenancy:run --tenant 00000000-0000-4000-8000-000000000001 -- school:report --label 'Morning report'
cargo run --locked --example tenant_report -- tenancy:run --tenant 00000000-0000-4000-8000-000000000002 -- school:report --label 'Morning report'
```

The first report prints the label, school A’s UUID and `alpha`. The second exits
with an error because only school A is authorized. See the [configuration
guide](../src/README.md#running-a-tenant-report) for the supported commands
and security boundaries. Run `cargo test --locked --test configured_run`
for the automated fixture, which needs no SQLite CLI.

## Other examples

The [tenant and central admin integration](../tests/durable_admission/phase4.rs) is a runnable Laravel routing example with synthetic SQLite data. Run `cargo test --locked --test durable_admission feat_17_` from the repository root. The authorized tenant update and central action succeed. Cross-tenant routes and unauthorized actions are denied.

The [local deployment lab](DEPLOYMENT.md) runs PostgreSQL, SQLite and Redis with synthetic fixtures and checks fail-closed readiness.

Start with examples that correspond to working functionality:

1. Register a synthetic tenant and resolve it from an explicit identifier.
2. Enter central or tenant execution and demonstrate context restoration.
3. Integrate with a minimal Laravel Rust application.
4. Demonstrate isolated database-backed data for two tenants.
5. Show resource integration (cache, files, sessions and queues) when implemented.

Each example should explain prerequisites, configuration, what it demonstrates, the exact run command and the expected result. Use small synthetic fixtures and placeholder values instead of real applications or secrets. Keep examples aligned with the current supported API; avoid representing proposed or unverified features as working examples.
