# ADR-005 — Offline reconciliation of SQLite leases

Proposed for owner review, 26 December 2026. Extends ADR-004 for the synthetic, single-host local filesystem configuration only. Schema v4 requires a fresh registry. No production migration.

## Why process exit matters

Native commit or rollback can continue after a Rust future or registry handle drops. A heartbeat, elapsed time or a dropped handle cannot prove quiescence. Each process takes a shared OS lock on the registry's dedicated guard file before admitting durable executions. A process retains its locks until exit, including after cancellation and uncertain native errors. A process may participate in at most 256 registries. Exhaustion refuses new registries. The exclusive maintenance lock therefore requires every participating worker process to exit, including idle ones. Unrelated registries use independent guards. Standalone central inspection needs no worker lock.

This relies on stable private directories and cooperative processes with working local file locks, verified on Linux. Do not unlink, replace, copy, hard-link, remount or restore the registry, guard or tenant files. Do not mix versions, local-only handles or other writers. Never use this protocol on network filesystems or across hosts. Missing or invalid guards fail closed. Registry creation failure requires inspection of the new files.

## Controlled incident procedure

1. Stop ingress, rotate or retire the affected tenant, then stop all durable worker processes sharing this registry. Record the target revision. Use a separate maintenance process.
2. Inspect the actual tenant database and all external effects of earlier revisions. Establish committed, rolled-back or compensated outcomes under application policy. If any outcome remains unknown, keep quarantine. Do not retry the original operation.
3. A trusted operator with explicit central authority supplies positive, opaque operator and evidence references from the incident record. The package cannot authenticate external references or determine business outcomes. The caller must independently authorize the operator for this target.
4. Call `reconcile_stopped_workers` with the reviewed revision. Under exclusive lock, a native transaction checks store and revision, archives the complete older lease set and deletes precisely that set. Any current lease, missing lease, count mismatch, journal error or stale revision aborts. No new authority is issued. A lost acknowledgement requires inspecting the journal and drain status before taking further action.
5. Verify drain status, rebuild catalogs and authorize fresh grants before resuming ingress. Keep the private journal protected with the registry. It includes canonical identity, lease references, generations and incident references. No automated cleanup, online recovery or distributed crash safety is claimed.

[Crash test](../../tests/recovery.rs) uses a second test process, a pending native transaction, real process termination, SQLite rollback inspection, journal verification and fresh re-admission. It covers a known rollback. External effects and unknown commits require independent review.
