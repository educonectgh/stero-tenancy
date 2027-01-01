# Tenant integrations for Laravel Rust 0.7.0

These APIs use the existing durable admission and resource providers.
Continue to authorize tenant selection before entering scope. A tenant
ID, a URL or an event alone cannot authorize an operation.

## F01 · Queues

The ID-only queue runs `stero_tenancy::queue::CleanWorker` around each
attempt. It rejects inherited central and tenant scopes. The guarded driver
checks the reservation before Laravel can restore a model. The handler
checks the receipt, observes and authorizes the current revision, enters
scope and settles leases. Retries go through admission again.

Use `IdQueue::then` for ordered, checkpointed steps and
`IdQueue::dispatch_batch` for preauthorized independent sends. A batch can
partially dispatch. The dedicated driver rejects broker-supplied native
chains and batches because the signed envelope does not cover their callbacks.
On a separate native queue, ID-only jobs may return `CleanWorker` from
`middleware(&self)`. Laravel runs model restoration before middleware and
failure hooks separately. Independently authenticate and admit every job
and callback, including chain continuations and batch completion callbacks.
See the [worker tests](../tests/durable_admission/queue.rs).

## F02 · Cache

Resolve the configured resource `Store` through Laravel's container and use
its typed, guarded cache inside admitted tenant work.

```rust
use stero_tenancy::resources::Store;

let store = laravel::resolve::<Store>().await?;
let cache = store.tenant_cache();
let ttl = std::time::Duration::from_secs(60);
cache.put("profile:7", 42, ttl).await?;
let profile = cache.get::<i64>("profile:7").await?;
```

Values are limited to 8 KiB after serialization and TTLs to one second through 30 days.
Laravel JSON values and locks have a separate revision-bound namespace.
Flush clears only that namespace's entries and preserves locks. Unlock and
refresh require the owner. Forced release is unsupported. Keep the package
`Cache::remember` for concurrent callers that need the winning candidate.

Laravel Rust 0.7's repository memoizes values and misses before calling the
custom store, so a repository cannot enforce tenancy on every access. The
former `Store::laravel_cache()` driver registration is intentionally removed;
`TenantCache` does not implement the Laravel cache store trait and has no
memoized repository. Remove the old named custom store configuration and
replace calls to `laravel::cache::store("tenant")` with the guarded handle.
Each access requires the current durable scope even when a handle is retained
across executions. The wrapper uses application keys directly (no Laravel
manager prefix), so entries from the former named store may miss. Do not use
a failover store with an unscoped fallback. Native cache registration remains
on hold until upstream offers a safe per-access hook for memoized reads.

## F03 · Sessions and authentication

Register `services.instance(sessions.request_guard())` using the same
`Arc<Sessions>` as the route middleware. Apply durable tenant admission,
then `sessions.middleware(policy).protect_against_csrf()`, then
`laravel::auth::Authenticate::via::<TenantSessionGuard>()`. Read
`request.user::<SessionUser>().await?` in the handler. The guard requires
the verified request, the same durable execution and a live rotated stamp.
Use `SessionControl::logout` for revocation. Keep the membership policy
and the tenant cookie separate from central login. Omit session fallback.
The [HTTP tests](../tests/durable_admission/phase4.rs) show the full setup.

## F04 · Private files

On Unix, pass validated Laravel uploads to
`disk.put_file_as("photo.jpg", &form.photo, limit).await?`. Choose the
name and byte limit on the server. Authorize the object and validate its
content first. `put_contents` accepts Laravel storage inputs and
`get_with_limit` returns Laravel bytes. These calls retain descriptor-relative
access, checked names and atomic writes. Keep private downloads behind the
existing ticket and permission checks. No global disk switch is required.

## F05 · URLs and assets

In central scope, `tenant_route` and `temporary_route` take a current
revision, a Laravel handler and route parameters. The latter also takes
a dedicated encrypter and lifetime of up to one hour. Use tenant-safe,
same-origin routes with simple path segments. Query parameters, ambiguous
domains and foreign origins fail closed. The package signs the final HTTPS
destination. Verify it with `verify_url` using the exact URL and expected
path. Laravel's native signed route would bind the original host.

During admitted execution use `current_url` and `current_vite_asset` on the
same registry instance. Pass a trusted production manifest. Only hashed
JavaScript and CSS entries under `assets/` qualify. Background generation
uses `background_url` or `vite_asset` with an authorized revision.

## F06 · Resource synchronization

Use `propagate` with a schema, expected version and application policy.
Native V5 uses the existing migrated tables. Reauthorize mappings with
`rebind_sync` after rotation. Prefer claimed, idempotent queued delivery.
Manual deliveries require application-side serialization and a confirmed
write before `acknowledge_sync`. The two [sync events](EVENTS.md#resource-synchronization)
only report commits. Preserve unresolved claims for review. On legacy SQLite
and native V5 (SQLite, PostgreSQL, MySQL, MariaDB), `sync_claim` inspects the
exact recorded claim using a current registry observation. Stop all workers,
reconcile outstanding leases and database receipts, and independently verify
the destination before `review_sync_claim` with the exact claim and a nonzero
external evidence reference. Keep the sync failure journal intact. Its history
distinguishes successive attempts of the same delivery. Recovery records the review atomically without
acknowledging or replaying the write. Rebind rotated active mappings under
fresh policy and resume idempotent delivery. Retired mappings cannot resume.

## F07 · Local checks

```sh
cargo test --locked --features postgres,mysql --lib --test domains --test durable_admission
cargo test --locked --features inertia --test durable_admission feat_16_
bash scripts/check-features.sh
```

The first command skips ignored server tests. Use the
[server-only runner](../tests/README.md#server-only-runtime-acceptance)
to exercise each server without SQLite. The installed queue still needs
SQLite. Run the native admission,
Fleet, receipt and physical isolation cases separately with disposable
loopback databases as described in the [test guide](../tests/README.md).
Full verification remains a separate manual step.
