# Stero Tenancy handoff

Updated 2027-01-01 for D01–D10. The [events guide](EVENTS.md) covers
48 public events. Database and Fleet changes are pending owner review.

## How to continue with the owner

- The owner uses a planning chat for decisions and short, copyable prompts, then an implementation chat for one selected task. When given a completion report, acknowledge the result, check only the next relevant code boundary and supply the next prompt. When asked to implement, do the selected work and stop.
- Aim for 30–45 minutes per task, **45 minutes maximum including verification**. Combine related work. Skip checks already proved on the same code. Avoid repeated audits, long recaps and new subdivisions. Ask before extending the agreed scope. Report remaining limitations honestly.
- Follow [repository instructions](../AGENTS.md). Preserve unrelated edits. Use `apply_patch` for manual edits. No Python edits. No commit or push unless requested. Keep Husky enabled and use Conventional Commits with `[skip ci]`. Full verification is manual only.
- After a confirmed milestone, update the next task and any open risks here. Keep detailed verification evidence in [project status](PROJECT_STATUS.md).

## Current state

The D01–D10 work builds on `d7d43bd`. Check `git status -sb` before editing.

| Work | Outcome |
|---|---|
| R01–R09 | Closed. PostgreSQL and MySQL compile independently of SQLite. Redis and Inertia no longer select SQLite. All 12 feature configurations passed. Live server acceptance and Full verification were outside R09. Do not reopen or extend R08. |
| E01–E09 | Native event definitions, tenant creation, metadata updates, rotation, retirement, domain replacement and transfer wired for both registries. E10–E11 covered by existing rollback, ordering and listener tests. |
| E12–E15 | Initialization and teardown cover direct and durable execution. Bootstrap events are pipeline-only. Owner reported focused tests, strict Clippy, formatting and diff checks passed on Rust 1.100.1. |
| E16 | Developer guide covers all 28 public events, including `DeletingTenant` and `TenantDeleted` on registry retirement. The registration doctest runs without a database driver. |
| D01–D10 | Added 20 database and Fleet events. Activation now uses the registry tenant and domain sequence. See [project status](PROJECT_STATUS.md) for verification boundaries. |

Laravel Rust **0.7.0** supplies dispatch and subscription. Stancl v3.10.1 and the pinned v4 snapshot supply behavioral references. Preserve Rust ownership, explicit authorization, revision fencing, lease settlement, synchronous cleanup and quarantine. Event payloads never grant access. Keep existing observers and durable receipts. Avoid a second dispatcher or ORM.

## Behavior to preserve

- [Registry lifecycle](../src/persistent_registry/lifecycle.rs) uses immediate before events. Rejection aborts the write. After events run after successful commit and native protection lock release. Laravel reports listener failures without undoing the write or triggering another generated-ID attempt. A transfer emits one update for the transferred name with both owners. Unchanged domains emit nothing.
- [Scope](../src/scope.rs), [durable admission](../src/durable.rs) and [pipeline](../src/lifecycle.rs) own execution. Durable initialization follows lease acquisition. Only an authorized central parent receives central restoration events. Teardown errors preserve cleanup. Cancellation and panic cannot guarantee async notifications.

## Next planned work

Review D01–D10 before selecting the first F task. Preserve [durable receipts](../src/persistent_registry/database_events.rs), the [activation sequence](../src/persistent_registry/fleet/pool.rs) and mandatory cleanup. F tasks cover queues, cache, sessions, storage, URLs and resource synchronization. These remain planned.

Use [source responsibilities](../src/README.md), [verification guide](../tests/README.md), [research baseline](research/README.md) and [specification](../SPEC.md) for details. The conventions audit predates these changes. Current code and dated verification evidence take precedence over its recommendations.
