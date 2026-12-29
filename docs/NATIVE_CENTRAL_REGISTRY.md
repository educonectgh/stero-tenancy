# Native central registry (experimental)

This foundation stores canonical tenant identities, metadata, revisions, tombstones and domain ownership through a dedicated Laravel database connection. The supported native driver selections are SQLite, PostgreSQL, MySQL and MariaDB (with their corresponding crate features enabled). All drivers use the published schema. Parameter binding, target checks and schema inspection use driver-specific SQL. The marker-row write serializes compliant writers inside a transaction. Canonical IDs are stored in full and checked against an indexed digest, not inferred from database collation.

## Setup and boundaries

- Publish the central migration templates directly in `database/migrations/`
  and review them before applying them with Laravel's ordinary `migrate` on
  the dedicated central connection. The `tenant/` subdirectory is excluded
  by Laravel 0.7.0's nonrecursive migration discovery. Do not apply the central
  set to tenant databases or adopt existing tables.
- Under explicit central authority, use `NativeRegistry::initialize` once against empty migrated tables, and `NativeRegistry::open` to reopen. Neither operation runs DDL.
- Pass `(&verifier, &central_config, &tenant_configs)` to either constructor. Supply the complete trusted tenant target inventory, using an empty slice only when there are no tenant targets. Rebuild the registry when the inventory changes. The registry opens its own pool and checks the actual target inside each transaction. Configuration cannot discover undeclared targets or revoke grants.
- Provide distinct database names and logins for tenant and central stores. PostgreSQL requires ownership of the public registry tables. MySQL and MariaDB require InnoDB and direct database-wide TRIGGER visibility. Keep these privileges confined to the dedicated registry database.
- For SQLite provision an existing owner-only file (0600) in a private directory (0700) using an absolute canonical path. Run untrusted tenant processes under separate Unix accounts. File permissions cannot isolate code running under the owner UID.
- Restrict database credentials and writes to the registry owner. Do not directly mutate these tables. The marker is not a substitute for connection isolation or authorization.
- This API is experimental and opt-in. It does **not** replace the existing SQLite durable authority, nor is it selected automatically by the provider. Durable leases, receipts, provisioning/fleet state, worker fencing, recovery and migration of existing authoritative data must be ported and verified before native central storage becomes a complete production backend. The installer and existing runtime continue to use their existing authority boundaries.

## Public table names and registry identity

- `tenants`: canonical typed identity encoding, indexed identity digest,
  metadata, revision, and active/retired flag.
- `domains`: unique normalized hostnames, owner foreign key to `tenants`,
  and per-owner order.
- `tenancy_meta`: singleton row (primary key 1), stable store UUID,
  schema version, and monotonically increasing write serial. Each compliant
  write locks/increments this row inside the same transaction, fencing
  concurrent registry writers across pools. The UUID distinguishes revisions
  from different stores. The migration creates the table **empty**; only
  explicitly authorized `NativeRegistry::initialize` can mint the marker.
  Do not delete/reseed this row, reset the serial or regenerate store identity.

`tenancy:install` inside the application remains the independent authorized
installation of `tenancy_fields`; it is not ordinary registry migration or
registry initialization. Existing SQLite durable authority tables are not renamed.

## Compatibility with previously published migration files

Earlier native migrations used `tenancy_native_meta`,
`tenancy_native_tenants`, and `tenancy_native_domains`. The installer
preserves rather than overwrites prior files, and refuses the old paths or
changed migration bodies. Migration basenames remain exactly
`0001_create_tenants` and `0002_create_domains` so Laravel's filename-based
ledger does not treat relocated files as new migrations. New templates reject
existing legacy or overlapping registry tables before their DDL; opening or
initializing a native registry rejects old or mixed layouts. There is no
fallback to the old names and no automatic data migration.

See [existing installs](../installer/README.md#existing-installs) for
unapplied files. For any applied/uncertain installation, stop and inventory
the original migration ledger, all three tables, constraints, rows,
ownership and marker under exclusive maintenance. Preserve the originals,
including the store UUID, version, serial, canonical identity/revision,
domain ownership/order and tombstones. Any renaming of an initialized
registry requires a new explicitly reviewed forward migration (including
foreign key validation and recovery on the actual engine), not a fresh
schema or an edit to previously applied migrations. MySQL/MariaDB DDL can
partially commit; inspect any interrupted changes before proceeding.

The earliest PR #59 draft also omitted `domain_order`. For an explicitly
inspected, empty, exclusively owned, uninitialized **canonical-name** staging
schema only, the legacy regression fixture demonstrates an additive
`domain_order` column and unique `(identity_hash, domain_order)` index via
Laravel. Incomplete columns/constraints fail before the marker is written.
Populated schemas must use a separate reviewed data migration. Do not blindly
apply this additive change to earlier native layouts.

## Verification

Run `cargo test --locked --all-features --test native_registry` for the local SQLite fixture. For each server driver, create a new empty disposable loopback database named `tenancy_native_registry`, with an isolated `tenancy_native` account. Set `TENANCY_NATIVE_TEST_PASSWORD` and the appropriate port (`TENANCY_NATIVE_POSTGRES_PORT` or `TENANCY_NATIVE_MYSQL_PORT`). Run these tests separately against the matching engine, never production:

- `cargo test --locked --all-features --test native_registry native_postgres_registry -- --ignored --exact`
- `cargo test --locked --all-features --test native_registry native_mysql_registry -- --ignored --exact`
- `cargo test --locked --all-features --test native_registry native_mariadb_registry -- --ignored --exact`

Fixtures exercise explicit initialization, reopen, authority denial, typed identity separation, collisions, domain conflicts and atomic transfer, stale revisions, concurrent updates and tombstone retention. The server fixtures are explicitly ignored by default to avoid touching external databases.

The same fixtures now also check concurrent duplicate creation and domain
ownership, and deny tenant-scoped or foreign-issuer access. The default tests
include a fresh SQLite legacy upgrade. For each server, create a **second**
new empty disposable loopback database named `tenancy_native_registry_legacy`
with the same isolated test account, then run the matching legacy test:

- `cargo test --locked --all-features --test native_registry native_postgres_legacy_upgrade -- --ignored --exact`
- `cargo test --locked --all-features --test native_registry native_mysql_legacy_upgrade -- --ignored --exact`
- `cargo test --locked --all-features --test native_registry native_mariadb_legacy_upgrade -- --ignored --exact`

## Independent review gates

- Verify fresh and legacy schema migrations, metadata/identity constraints,
  canonical domain equality/collation and atomic ownership change on all
  four actual engines. SQL Server is not available in pinned Laravel Rust 0.7.0.
- Verify concurrent initialization and mutation across independent connection
  pools/processes, stale revisions, cross-store replay and rollback following
  contention, cancellation and failure. Confirm marker locking is effective
  under each engine's real isolation and transactional storage settings.
- Prove the central connection is physically isolated from tenant credentials
  and tenant targets; test unauthorized database access, not merely scope.
- Separately evaluate performance and availability of the serialized write
  lock, schema/constraint validation, database privilege requirements,
  and durable authority/fleet integration before production readiness.
- Initialization and reopen require primary keys, the owner/order unique
  index, the ownership foreign key and InnoDB on MySQL/MariaDB. These checks
  do not validate every column constraint, collation or database privilege.
  Review the physical layout and grants independently before use.
