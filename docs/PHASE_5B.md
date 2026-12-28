# Phase 5B review evidence

[PR #38](https://github.com/educonectgh/rust-tenancy-lab/pull/38) was merged by the owner. This follow-up starts from `151eab4` and retains the review fixes in `d11a31a`. No lifecycle tables or package dependencies were added. The target is Laravel Rust 0.7.0, Linux and Rust 1.100.1 with the committed lockfile. The owner’s agent retains review and acceptance.

The [initial SQLite run](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52251908230) passed six named checks at `f487f21`. [Phase 4](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52251908216) passed after a rerun of RES-01. Local high-contention SQLite tests also encountered locked writers. Commit `ffbe3ba` queues transactions at one connection per registry handle. Independent handles still contend through SQLite. The [later hosted build](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52254804051) could not start because of the account billing gate.

## Local acceptance filters

Use `cargo test --locked --test durable_admission <filter>` except where the table specifies `phase5a`. The [workflow](../.github/workflows/phase5b.yml) rejects zero matches and ignored cases. A passing filter covers only the behavior described here.

| Row | Filter | Evidence and boundary |
|---|---|---|
| CTX-05 | `ctx_05_` | Active snapshot, canonical order, exact IDs, duplicate and unknown rejection, policy preflight, per-iteration admission, stop or continue, cancellation between iterations. A dropped operation still follows the existing quarantine protocol. |
| OPS-10 | `ops_10_` | Native active list, denied policy and bad filter. Pending output is exercised in OPS-13. Text selectors are the CLI input format. |
| OPS-11 | `ops_11_` | Registered noninteractive application operation with positional and option validation in policy, scoped exit codes and continuation. The operator returns scoped stdout and stderr. |
| OPS-14 | `ops_14_` in both suites | Central and tenant selection, explicit all, exact migration targeting, opt-in ready files and central manifest. |
| DB-28 | `db_28_` | SQLite preview, confirmation, bounded waves, failed migration, retry of one target, fresh and rollback. Server cases live in the PostgreSQL and MySQL package jobs. The caller must inspect outcomes, reconcile ambiguous commits and select retries explicitly. |
| DB-29 | `db_29_` | SQLite-only versioned schema manifest, empty destination, corrupt definition rollback, lagging history refusal and reversible checkpoint. No portable server dumps. |
| DB-30 | `db_30_` in phase5a | Central refresh preserves files unless separately approved exact retired revisions are supplied. Inspect unresolved purges before retry. The 5A retention suite separately exercises failed cleanup. |
| OPS-13 | `ops_13_` in phase5a | Maintenance, one link, pending listing and refill. The PostgreSQL shared-schema suite exercises the policy command. The expiry service requires PR #39 which includes the combined console test. |
| OPS-07 | `ops_07_` | Native durable workers, mixed tenant and central operations, scope rejection and final application failure callback. Existing Phase 4 tests cover after-commit rollback, retries and listener checkpoints. Full native batch and uniqueness-lock composition remains open. |
| OPS-08 (optional) | `ops_08_` | In-process workflow with bounded selection, one active step, retry, duplicate completion suppression and revision rejection. No persistent workflow resume after process exit. |

## Operator review

Use a dedicated offline application for maintenance. Configure the SQLite pool with `with_migrations` and separate central and tenant manifests. Preview with `tenancy:fleet migrate --all -- --preview`. Add `--include-pending` after the separator only when explicitly authorized. The pool holds the worker lock, checks the allocation and uses its existing file ownership marker. Pending work does not mint a grant. Changing the pool template and backfilling existing files are separate deployment decisions.

Configure PostgreSQL policy administration with a dedicated administrator connection and a validated shared schema. The central command previews the statement count and confirmation runs the manifest transactionally. Inspect the full manifest in trusted application configuration. Do not expose the admin connection to runtime tenants.

After PR #39 is available, wire `with_expiry_service(|registry, preview| async move { registry.expired_impersonation(preview).await })`. Preview and confirmation evaluate the current expiry cutoff separately. The command cannot choose a future cutoff.
