# Project status

**Current phase:** package architecture and incremental development  
**Implementation:** tenant identity, central lookup, async scopes, Laravel Rust route middleware, isolated SQLite reads and a scoped text-column update

**Repository:** [educonectgh/rust-tenancy-lab](https://github.com/educonectgh/rust-tenancy-lab)

## Completed or observed

- Primary-source [research baseline](research/Rust_Tenancy_Technical_Research_Report.md) completed and merged in [PR #1](https://github.com/educonectgh/rust-tenancy-lab/pull/1). Tracks 130 grouped parity requirements, 103 source/test/config files and five community crates; it is not evidence of implemented parity.
- The first Laravel Rust 0.4.0 build and public-facade smoke test passed on [GitHub Actions](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/49876715550), using Rust 1.99.1. The experiment is retained in [PR #2](https://github.com/educonectgh/rust-tenancy-lab/pull/2); the committed-lockfile repeat was not completed. No tenancy functionality was tested by that build.
- The project owner chose to simplify: keep research and package implementation in the same private repository, develop incrementally, and use stand-alone experiments only for material uncertainties.
- The foundation implements validated tenant identifiers, central registry lookup and explicit central and tenant scopes. The application authorizes operations before scope entry.
- Laravel Rust 0.4.0 route middleware reads a matched `{tenant}` parameter, runs the application policy and central registry lookup, and scopes downstream route middleware and handler dependencies. This is partial evidence for ID-04 and ID-13. Framework-wide middleware, tenant-local sessions and resource isolation remain separate work.
- Foundation tests exercise missing and conflicting scope, registry results, concurrent siblings, nested return and error paths, cancellation, pending futures resumed under a different scope and spawned tasks. This is partial evidence for CTX-02, CTX-03, CTX-04 and CTX-13 in the research baseline. Framework and resource parity remain unverified.
- Local verification on Rust 1.100.1 passed with `cargo test --locked --offline` (9 foundation tests and 5 Laravel Rust HTTP integration tests) and `cargo clippy --locked --offline --all-targets -- -D warnings`.

## SQLite query isolation milestone

- The pinned Laravel Rust source resolves a default table builder through the manager's future-local default and a named builder through its explicit name. A connection-bound builder retains the native connection entry. These paths reach the native query-start hook through that entry. [Manager and default selection](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db.rs) · [Builder connection resolution](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/builder.rs) · [Query execution](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/query.rs)
- The pinned transaction source calls a guard on root begin and savepoint begin. SQL run through a transaction reaches the query hook. Native commit and rollback dispatch directly to transaction lifecycle commands. [Connection transactions](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/connection.rs) · [Transaction lifecycle](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/transaction.rs)
- The slice registers explicit tenant-to-name ownership in a private Laravel manager with read-only SQLite connections. It checks ownership at lookup and on every poll of a read or transaction. The application uses its existing tenant route middleware and authorization policy. [Database API](../src/database.rs)
- The native hook test verified that a retained transaction rejected a query and a savepoint under the wrong tenant, yet allowed that tenant to commit the original insert. The owning tenant read the committed row afterward. [Native hook test](../tests/native_database_hooks.rs)
- The guarded integration tests verified that authorized HTTP requests for A and B read different records with the same ID through ordinary and transactional reads. The tests exercised explicit connection selection, retained handles, missing and conflicting scope, and rejection of hard links to another tenant's file. Laravel transaction observers confirmed savepoint rollback after callback failure, outer commit, and root rollback when a pending transaction was polled under a different tenant. This is partial evidence for DB-01, DB-07, DB-21 and SEC-02. [SQLite integration tests](../tests/database_isolation.rs)
- Local Rust 1.100.1 verification passed with `cargo test --locked --offline --test database_isolation --test native_database_hooks` (5 tests), `cargo test --locked --offline` (19 tests), and `cargo clippy --locked --offline --all-targets -- -D warnings`.

## SQLite write milestone

- `TenantDatabases::sqlite_writable` opens existing tenant files for writes. `TenantConnection::update_text` binds a text value and updates by integer ID through the existing guarded transaction callback. A nested update uses a savepoint and commits with the outer transaction. The original `TenantDatabases::sqlite` constructor keeps SQLite read-only. [Database API](../src/database.rs)
- Integration tests verify that the owning tenant's change persists, a retained handle rejects unscoped and cross-tenant updates, and the other tenant's row stays intact. Dropping a pending callback or resuming it in a different tenant scope rolls back the update. A failed nested callback rolls back its update while the outer transaction can still commit. This extends partial evidence for DB-21 and SEC-02. [SQLite integration tests](../tests/database_isolation.rs)
- Local verification on Rust 1.100.1 passed with `cargo test --locked --offline` (21 tests) and `cargo clippy --locked --offline --all-targets -- -D warnings`.

## Pinned research baseline

| Reference | Version / revision |
|---|---|
| Laravel Rust | [0.4.0](https://github.com/laravel/rust-framework/tree/4271251a0a4839c8698088f9e2f2137289a86450) |
| Stancl stable | [v3.10.1](https://github.com/archtechx/tenancy/tree/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526) |
| Stancl development | [v4 snapshot](https://github.com/archtechx/tenancy/tree/0b3ab816a0d32783e4a59768b637ceb4a19863fd) |

## Incremental roadmap

| Stage | Focus |
|---|---|
| 1. Foundation | Tenant identity and contracts, central registry, execution scope and lifecycle. |
| 2. Identification and integration | Tenant resolution, framework provider, lifecycle extensions and bootstrapping. |
| 3. Database tenancy | Structural isolation, provisioning and migrations, shared database and schema strategies, security tests. |
| 4. Cross-cutting resources | Cache, storage, sessions, authentication, queues, background jobs and events. |
| 5. Remaining parity | Advanced life cycle, synchronization, console and other documented v3/v4 behavior; engine-specific integrations. |
| 6. Stabilization | Complete parity evidence, security review, documentation, benchmarks where valuable, pilot and release decision. |

The [source directory](../src/README.md) describes the first responsibilities. Each stage is developed with relevant normal and adversarial tests. The original [P0 experiment plan](P0_EXPERIMENT_PLAN.md) remains a reference, not a mandatory separate gate.

## Next step

Extend the database boundary incrementally. Additional write operations, provisioning, migrations, and additional database engines remain future work.

## Open decisions

Final crate name, license and publication; concrete public API and crate topology; database enforcement beyond the current SQLite operations and supported engines (including SQL Server); queue restoration strategy; migration and release policy.

Update this document following meaningful design changes or tested capabilities. Do not mark unimplemented or untested functionality as feature parity.
