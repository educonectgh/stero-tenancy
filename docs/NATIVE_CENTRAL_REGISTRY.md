# Native central registry (experimental)

This foundation stores canonical tenant identities, metadata, revisions, tombstones and domain ownership through a dedicated Laravel database connection. The supported native driver selections are SQLite, PostgreSQL, MySQL and MariaDB (with their corresponding crate features enabled). The same persistence operations run against each dialect; no SQLite-specific schema or SQL is used. The marker-row write serializes compliant writers inside a transaction. Canonical IDs are stored in full and checked against an indexed digest, not inferred from database collation.

## Setup and boundaries

- Publish the central migration templates from the configured installer and review them before applying them with Laravel on the dedicated central connection. Do not apply them to tenant databases or adopt existing tables.
- Under explicit central authority, use `NativeRegistry::initialize` once against empty migrated tables, and `NativeRegistry::open` to reopen. Neither operation runs DDL.
- Restrict database credentials and writes to the registry owner. Do not directly mutate these tables. The marker is not a substitute for connection isolation or authorization.
- This API is experimental and opt-in. It does **not** replace the existing SQLite durable authority, nor is it selected automatically by the provider. Durable leases, receipts, provisioning/fleet state, worker fencing, recovery and migration of existing authoritative data must be ported and verified before native central storage becomes a complete production backend. The installer and existing runtime continue to use their existing authority boundaries.

## Verification

Run `cargo test --locked --all-features --test native_registry` for the local SQLite fixture. For each server driver, create a new empty disposable loopback database named `tenancy_native_registry`, with an isolated `tenancy_native` account. Set `TENANCY_NATIVE_TEST_PASSWORD` and the appropriate port (`TENANCY_NATIVE_POSTGRES_PORT` or `TENANCY_NATIVE_MYSQL_PORT`). Run these tests separately against the matching engine, never production:

- `cargo test --locked --all-features --test native_registry native_postgres_registry -- --ignored --exact`
- `cargo test --locked --all-features --test native_registry native_mysql_registry -- --ignored --exact`
- `cargo test --locked --all-features --test native_registry native_mariadb_registry -- --ignored --exact`

Fixtures exercise explicit initialization, reopen, authority denial, typed identity separation, collisions, domain conflicts and atomic transfer, stale revisions, concurrent updates and tombstone retention. The server fixtures are explicitly ignored by default to avoid touching external databases.
