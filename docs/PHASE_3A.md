# Phase 3a structural database acceptance

The declared lab uses Laravel Rust 0.7.0, a single-host durable SQLite registry, private Laravel runtime catalogs, and disposable SQLite, PostgreSQL 18.7, MySQL 9.7.4 and MariaDB 12.3.4 data stores. Application policy authenticates callers and authorizes each operation independently of tenant identity. The application controls allocation mappings, credential custody and server grants.

## Owner sign-off

On 27 December 2026, the project owner signed off all 20 Phase 3a requirements for the declared Linux lab. The reviewed implementation is commit `52f9a64338447434de1725b2a5d173016bd77aad`. All seven Package CI jobs passed on that exact commit, including both pinned Rust versions, the three server engines, the driver-free suite, and formatting and lint. [Package CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52155452292)

The approval covers the checked runtime and offline operations described below. Production deployment, data migration, and Phase 3b acceptance require separate decisions.

| Requirement | Acceptance evidence for the declared lab |
| --- | --- |
| TEN-09 | Typed [PostgreSQL](../src/database/postgres.rs) and [MySQL-family](../src/database/mysql.rs) options, exact allocation names, credentials and endpoint validation. The [PostgreSQL provisioning test](../tests/postgres_isolation.rs) exercises a disabled audited template, and the [endpoint tests](../tests/postgres_replica.rs) run distinct writers. |
| CTX-11 | Authorized subscribers can read [operation receipts](../src/persistent_registry/database_events.rs). Create, migrate, seed, rollback, fresh and delete have dedicated action values. Tests exercise retry deduplication, failed effects, a canceled pending receipt, read access, and explicit reviewed outcomes. Pending or unconfirmed events fence runtime admission and further physical operations. |
| DB-01 | Private Laravel CRUD uses overlapping local IDs on separate real databases. Missing scope, stale handles, wrong connection names, and unavailable reader or writer endpoints fail closed. The SQLite HTTP test also verifies ordinary Laravel facade lookup does not select the tenant connection. |
| DB-02 | [Durable admission tests](../tests/durable_admission.rs) verify explicitly granted reads of the active own central record, denied writes and foreign registry reads, and stored models retaining the original catalog binding. |
| DB-03 | The [MySQL fixture](../tests/mysql_isolation.rs) exercises named provisioning, failed ownership setup with a limited admin, migrations, seed, guarded CRUD and drain-aware deletion. |
| DB-04 | The same suite executes separately on real MariaDB, with the declared native MariaDB dialect and restricted logins. Invalid engine configuration and role or credential paths deny. |
| DB-05 | The [PostgreSQL suite](../tests/postgres_isolation.rs) proves scoped database access, role grants, missing CREATE privileges, active native transaction fencing, and deletion after retirement, lease drain and physical session close. |
| DB-06 | The schema fixture uses distinct restricted roles, overlapping rows, qualified and unqualified operations, and resets the transaction-local search path on reused sessions. |
| DB-07 | The [SQLite suite](../tests/database_isolation.rs) covers unique existing files, hard links, path replacement, private independent memory databases and reuse with overlapping IDs. |
| DB-08 | The [recovery tests](../tests/recovery.rs) verify offline checkpointing of the exact retired file and SQLite-owned sidecar cleanup. A runtime query-start guard admits only single builder DML/read statements and rejects ATTACH and statement batches. The native driver has no authorizer hook. Trusted offline initialization and migrations run through separately bound central entries. |
| DB-09 | The server tests cover validated prefix/suffix, audited templates, typed writer parameters, distinct writer endpoints and actual standby/replica routing. [PostgreSQL](../tests/postgres_replica.rs) and [MySQL/MariaDB](../tests/mysql_replica.rs) use real replication and writer-pinned transactions, with endpoint failure and budget denial controls in PostgreSQL. |
| DB-10 | Offline provisioners create disabled login accounts and manage exact table grants. PostgreSQL grant batches roll back on failure. MySQL and MariaDB leave the role locked until the operator verifies and completes the grants. Runtime tests exercise different roles and credential rotation. Password installation and enabling logins use the application's trusted administration path. |
| DB-12 | [Custom provisioning](../tests/custom_provisioning.rs) verifies declared Laravel engine capabilities, invalid registration, the exact bound runtime catalog, recorded create and retired deletion, and fencing after a partial or failed operation. |
| DB-13 | Typed options reject malformed names, endpoints, raw option overrides and invalid credentials. The [PostgreSQL TLS test](../tests/postgres_tls.rs) verifies hostname/IP matching and credential-generation rotation against a real server. MySQL and MariaDB verify password rotation and reject unverified remote modes. |
| DB-21 | Checked native CRUD and model relations expose no native transaction handle. Scope is checked at lookup, before query or transaction begin, during asynchronous execution, and at checked finalization. Cursor delivery stops at revocation and retains uncertain work. The [native hook control](../tests/native_database_hooks.rs) documents the upstream direct-commit bypass. The shared PostgreSQL suites recheck compatible guarded paths. |
| DB-22 | Aggregate and endpoint budgets reserve each pool's configured ceiling. Tests exercise over-budget registration, bounded replica checkout under a live cursor, transaction backpressure, idle eviction and generation fencing. Budget every deployed catalog and configure server-wide session limits operationally. |
| DB-24 | Central and tenant stores have separate tagged ledgers. An exclusive worker lock and central registry transaction serialize maintenance. Failed schema or seed work cannot report applied. MySQL-family DDL uncertainty persists as a pending marker. |
| DB-25 | SQLite and the three server dialects exercise selected and explicit all-target maintenance, ordered Rust migration callbacks, preview and exact result reporting. Empty and duplicate explicit selections are rejected. |
| DB-26 | Named Rust seeder callbacks target the selected store and run once per recorded version of the seed history. Tests verify replay, independent data, and transactional rollback on a failed SQLite seeder. |
| DB-27 | Fresh and rollback require explicit destructive confirmation. SQLite, PostgreSQL and both MySQL-family engines exercise dry run, fresh, and failure after a step has run. SQLite and PostgreSQL restore transactional changes. MySQL and MariaDB preserve the unresolved ownership marker and locked account for reconciliation. |

## Executed checks

Local results on 27 December 2026, with the committed Laravel Rust 0.7.0 dependency pin and locked dependency resolution.

| Configuration | Executed command and outcome |
| --- | --- |
| SQLite and native schema | `cargo +1.99.0 test --locked --offline --no-default-features --features sqlite,native-schema` and the same suite on Rust 1.100.1. Both passed 105 tests including doctests. |
| Driver-free core | `cargo +1.100.1 test --locked --offline --no-default-features` passed 47 tests including doctests. |
| PostgreSQL 18.7 | `cargo test --locked --offline --features postgres --test postgres_isolation --test postgres_shared --test postgres_shared_schema --test postgres_replica --test postgres_tls` passed 9 tests with two writers, a physical standby, and the ephemeral TLS fixture. |
| MySQL 9.7.4 and MariaDB 12.3.4 | `sh tests/support/test_mysql_replica.sh mysql` and `sh tests/support/test_mysql_replica.sh mariadb` passed three tests each. Each run used an independent writer/replica pair and included provisioning, recovery and replication checks. |
| Quality | `cargo fmt --all -- --check`, `git diff --check`, and locked Clippy with `--all-features --all-targets` and `--no-default-features --all-targets`, each with `-D warnings`, passed. |

See [fixture commands](../tests/README.md) for local reproduction and [Package CI](../.github/workflows/ci.yml) for the hosted matrix.

## Security review boundary

- SEC-02 relies on exact issuer, canonical tenant, registry and revision, and on restricted physical accounts.
- SEC-05 relies on generation fences, durable execution and operation leases, and explicit offline disposition of uncertain effects.
- SEC-07 relies on private native handles, exact per-server budgets, physical replica tests and cursor/transaction checks. Raw native commits and arbitrary native model or stream objects stay outside the supported runtime API. Management owns server-wide quotas and replication topology.
- SEC-11 relies on central operator authorization, verified physical allocation markers, separate admin credentials, explicit destructive intent and redacted audit records. Interrupted MySQL DDL is reconciled against actual schema and history before clearing the admin marker or unlocking the role.

The recorded approval and exact-commit hosted CI satisfy the [Phase 3a gate](../SPEC.md#6-incremental-delivery-and-phase-gates) for the declared lab. Post-merge CI will verify the integrated result.
