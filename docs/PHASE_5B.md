# Phase 5B review evidence

## Proposed owner sign-off

Approve Phase 5B for the tested Linux lab on Laravel Rust 0.7.0 and Rust 1.100.1. The acceptance scope covers CTX-05, DB-28 to DB-30, OPS-07, OPS-10, OPS-11, OPS-13 and OPS-14 within the limits below.

- Accept guarded batches and registered checkpointed steps as the supported queue composition. Batch dispatch follows the caller's transaction and reports each send separately. Raw native batch and chain metadata stay blocked on the guarded connection.
- Accept offline fleet maintenance, schema replay from reviewed migrations and reversible ledger compaction for the documented SQLite and dedicated PostgreSQL, MySQL and MariaDB configurations. Supported catalog objects define the replay scope. Operators must reconcile uncertain commits before retrying.
- Accept the documented noninteractive console, with application authorization and explicit scope selection. Defer persistent scheduling and workflow resume under optional OPS-08. The lab evidence covers its in-process workflow only.

Use the [exact-commit local evidence](PROJECT_STATUS.md#phase-5-sign-off-review) for this decision while GitHub Actions are skipped. This proposal awaits owner approval, including acceptance of the local verification gate.

[PR #38](https://github.com/educonectgh/rust-tenancy-lab/pull/38) was merged by the owner. [PR #40](https://github.com/educonectgh/rust-tenancy-lab/pull/40) followed at `a9ec967` and [PR #39](https://github.com/educonectgh/rust-tenancy-lab/pull/39) at `6eb63ab`. The target is Laravel Rust 0.7.0 on Linux with Rust 1.100.1 and locked dependencies. See the [current local evidence](PROJECT_STATUS.md#phase-5-sign-off-review).

The [initial SQLite run](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52251908230) passed six named checks at `f487f21`. [Phase 4](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52251908216) passed after a rerun of RES-01. Local high-contention SQLite tests also encountered locked writers. Commit `ffbe3ba` queues transactions at one connection per registry handle. Independent handles still contend through SQLite. The [later hosted build](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52254804051) could not start because of the account billing gate.

## Local acceptance filters

Use `cargo test --locked --test durable_admission <filter>` except where the table specifies `phase5a`. The [workflow](../.github/workflows/phase5b.yml) rejects zero matches and ignored cases. A passing filter covers only the behavior described here.

| Row | Filter | Evidence and boundary |
|---|---|---|
| CTX-05 | `ctx_05_` | Active snapshot, canonical order, exact IDs, duplicate and unknown rejection, policy preflight, per-iteration admission, stop or continue, cancellation between iterations. A dropped operation still follows the existing quarantine protocol. |
| OPS-10 | `ops_10_` | Native active list, denied policy and bad filter. Pending output is exercised in OPS-13. Text selectors are the CLI input format. |
| OPS-11 | `ops_11_` | Registered noninteractive application operation with positional and option validation in policy, scoped exit codes and continuation. The operator returns scoped stdout and stderr. |
| OPS-14 | `ops_14_` in both suites | Central and tenant selection, explicit all, exact migration targeting, opt-in ready files and central manifest. |
| DB-28 | `db_28_` | SQLite preview, confirmation, bounded waves, failed migration, retry of one target, fresh and rollback. The PostgreSQL provisioning test interrupts maintenance after a physical commit, checks the pending receipt and denied retry, and exercises recovery after offline review. The MySQL suite covers bounded fleet operations and engine-specific interruption behavior. |
| DB-29 | `db_29_` | SQLite replay, empty destination, rollback, lagging history refusal and reversible checkpoint. The PostgreSQL and MySQL provisioning tests separately exercise server replay, refusal and compaction. |
| DB-30 | `db_30_` in phase5a | Central refresh preserves files unless separately approved exact retired revisions are supplied. Inspect unresolved purges before retry. The 5A retention suite separately exercises failed cleanup. |
| OPS-13 | `ops_13_` in phase5a | Maintenance, one link, pending listing and refill. The PostgreSQL shared-schema suite exercises the policy command. The combined expiry regression exercises preview, purge and surviving token redemption. |
| OPS-07 | `ops_07_` | Mixed tenant and central batches stay out of the broker until commit, and rollback leaves it empty. A native SQLite worker proves revision-scoped deduplication, scoped retries and settled failure hooks. The same check also selects `id_only_queue_workflows_admit_every_job_and_callback` and `concurrent_workers_commit_rollback_retry_and_recycle`. |
| OPS-08 (optional) | `ops_08_` | In-process workflow with bounded selection, one active step, retry, duplicate completion suppression and revision rejection. No persistent workflow resume after process exit. |

## Operator review

Use `dump_schema` and `load_schema` on dedicated server allocations only. Supply immutable reviewed migrations with no seeders. The dump binds the exact server version, ordered migration names and supported schema definitions. PostgreSQL verifies schemas, tables, columns, constraints, indexes and sequences. MySQL and MariaDB verify native table definitions with simple identifiers. Both reject views, application triggers and routines. Review grants and connection settings separately. The checksum detects accidental corruption. Keep dumps inside trusted storage. The loader requires an empty destination and executes only the supplied migrations. Use preview before apply. MySQL-family DDL can commit before verification, so a failed apply can leave the allocation locked with its pending marker.

`compact_schema` checks the exact active registry set, drained revisions, pending pool state and matching dump on each server before invoking confirmation. A JSON checkpoint over 255 bytes is refused. Keep the original ordered migration manifest for rollback. Each allocation commits separately. Server fleet applies compare current ledger changes against the approved preview. Inspect durable maintenance receipts and reconcile uncertainty before retrying. Operate offline without independent database writers.

Call `IdQueue::install` before enabling `unique_until_expiry`. Configure all producers and consumers identically. The encrypted envelope binds this setting. The first reservation retains its key through the authenticated expiry, including across retries. Duplicate deliveries are rejected by the guard. This does not interrupt work still running at expiry. Choose a deadline longer than the worker time limit. `dispatch_batch` requires central authority and explicit group authorization. Members dispatch separately, with Laravel transaction hooks. Inspect each result and the commit outcome before retrying. Use registered checkpointed steps for ordered work. Raw embedded Laravel batch and chain metadata remain prohibited on the guarded connection.

Use a dedicated offline application for maintenance. Configure the SQLite pool with `with_migrations` and separate central and tenant manifests. Preview with `tenancy:fleet migrate --all -- --preview` to see the change count per target. Add `--include-pending` after the separator only when explicitly authorized. Active allocations use durable maintenance receipts. A ready allocation moves to preparing before migration and returns to ready after settlement. Review interrupted preparing allocations through the offline pool recovery path. Changing the pool template and backfilling existing files are separate deployment decisions.

Configure PostgreSQL policy administration with a dedicated administrator connection and a validated shared schema. The central command previews the statement count and confirmation runs the manifest transactionally. Inspect the full manifest in trusted application configuration. Do not expose the admin connection to runtime tenants.

Wire `with_expiry_service(|registry, preview| async move { registry.expired_impersonation(preview).await })` for impersonation cleanup. Preview and confirmation evaluate the current expiry cutoff separately. The command cannot choose a future cutoff.
