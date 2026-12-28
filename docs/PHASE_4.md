# Phase 4 resource isolation and workers

## Owner sign-off

On 28 December 2026, the project owner signed off Phase 4 for the declared Linux lab on Laravel Rust 0.7.0 and authorized merging PR #36. The approval covers the 20 requirements below, including optional RES-21, under the documented integration boundaries. The scope is the guarded standalone SQLite queue, the memory, SQLite and Redis 7.4.2 stores, and the tested file, session, authentication and diagnostics adapters. Production deployment and migration require a separate owner decision.

The reviewed implementation is commit `737fda11ed55e2893a83a88f39ca71c8ff580921`. All 21 Phase 4 jobs and all seven Package CI jobs passed on that revision. [Phase 4 CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52208724789) · [Package CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52208724855) · [PR #36](https://github.com/educonectgh/rust-tenancy-lab/pull/36)

PR #36 merged as `bc4182dd941d53669e81edf2ef11d20a72b1ff17`. Its sign-off commit, `cee75e4b79dd99f7f7ffb9d301d96c67605b92de`, contains documentation changes only relative to the reviewed implementation. The merge is in the history of the Phase 5 review checkout. [Merge commit](https://github.com/educonectgh/rust-tenancy-lab/commit/bc4182dd941d53669e81edf2ef11d20a72b1ff17)

## Focused SQLite worker rerun

On `cee75e4`, `cargo test --locked --offline --test durable_admission sqlite_workers::` passed all four tests with Rust 1.100.1 and Laravel Rust 0.7.0. Cargo and the SQLite test fixtures used the workspace volume after the temporary volume hit its disk quota. The rerun covered commit and rollback visibility, retry and worker reuse, checkpoint failure, timeout quarantine, and 1,000 dispatches split equally between two tenants. It exercised two independent Laravel application and worker instances sharing a real SQLite queue in one OS process. Separate OS processes and a distributed broker remain outside this proof. [Worker tests](../tests/durable_admission/sqlite_workers.rs)

## Evidence by requirement

The [workflow](../.github/workflows/phase4.yml) compiles the locked suites once, then reports one job per ID. Each job checks that every requested filter selects tests. The Redis jobs run with a disposable server and explicitly include the live test. The normal package workflow still runs its own feature and database matrix.

| ID | Verified behavior in the lab | Evidence |
|---|---|---|
| TEN-10 | Ordered synchronous and queued steps. A failed listener emits a lifecycle failure and prevents later listeners from running. Retry skips previously checkpointed steps. | [Bootstrap](../tests/bootstrap.rs), [workers](../tests/durable_admission/sqlite_workers.rs) |
| ID-06 | Encrypted tenant hint, expiry, tamper and membership denial. A grant is required separately. | [Cookie and HTTP tests](../tests/durable_admission/phase4.rs) |
| ID-09 | Expiry and refresh across two independently warmed caches, rotation, transfer, retirement and unavailable store | [Resolver](../src/resources/cache.rs), [tests](../tests/durable_admission/phase4.rs) |
| RES-01, RES-02 | Tag and full clear, explicit global access, multi-key writes, competing updates and owner locks | [Cache](../src/resources/cache.rs), [store tests](../tests/durable_admission/phase4.rs) |
| RES-03, RES-04 | Physical SQLite placement, outage, unconfirmed writes with retained leases, named Laravel Redis connection, bounded single-key script and unaffected queue key | [Stores](../src/resources/store.rs), [live tests](../tests/durable_admission/phase4.rs) |
| RES-05 | Scoped files, copy, rename, stream, delete, listing, traversal, symlink and root reuse checks | [Disk](../src/resources/disk.rs), [tests](../tests/durable_admission/phase4.rs) |
| RES-09, RES-10, RES-11 | Route admission before session and user lookup, duplicate cookies, rotation, logout, local and shared identity, guard, issuer and membership denial | [Sessions](../src/resources/session.rs), [HTTP and store tests](../tests/durable_admission/phase4.rs) |
| RES-12, RES-18 | Typed overrides, failure cleanup, 1,000 concurrent executions with cache, log, preference and file lookups, explicit central events and worker tags | [Context](../src/resources.rs), [concurrency](../tests/durable_admission/phase4.rs), [workers](../tests/durable_admission/sqlite_workers.rs) |
| RES-21 | Optional owner locks, memos, feature flags, quotas and isolated resets | [Tests](../tests/durable_admission/phase4.rs) |
| OPS-01, OPS-02 | Dispatch identity survives caller changes. Explicit central authority and tamper checks precede protected reads. | [Queue](../tests/durable_admission/queue.rs), [guard](../tests/durable_admission/worker_boundary.rs) |
| OPS-03, OPS-04 | Guarded SQLite timeout, rejected unsettled redelivery, lease quarantine, service for another tenant, bootstrap and reuse, and 1,000 dispatches drained by concurrent workers | [SQLite transport](../src/queue/sqlite.rs), [workers](../tests/durable_admission/sqlite_workers.rs), [offline recovery](../tests/recovery.rs) |
| OPS-05 | Reservation blocks native model restoration. Deferred lookup checks the authorized tenant, duplicate IDs and missing rows. | [Guard](../tests/durable_admission/worker_boundary.rs), [failure hook](../tests/durable_admission/queue.rs) |
| OPS-06 | Rollback discards dispatch, committed listeners run in order, and checkpoint or transport settlement failure keeps retry closed | [Workers](../tests/durable_admission/sqlite_workers.rs), [replay](../tests/durable_admission/worker_boundary.rs) |

## Integration boundaries

Use Laravel Rust 0.7.0 with the sqlite feature. Construct resources under the matching central grant. Use the same registry handle for durable tenant admission and resources on each node. Each protected resource call obtains a separate operation lease. Unknown completion stays quarantined under the [existing recovery policy](adr/0005-offline-reconciliation.md). Keep raw framework stores, credentials, queue administration and the session issuer in trusted code. The adapters cannot intercept unrelated raw calls.

### Queues

Follow the [guarded queue setup](../src/README.md#standalone-id-only-queue). Provision separate empty SQLite files for the transport and any database resource stores. Install the dispatch and step tables with IdQueue::install. Bind the driver returned by IdQueue::sqlite_driver to the dedicated custom connection on every consumer. Laravel maintains its own failed-job storage. The test starts two independent application and worker instances on the same host. It establishes no distributed broker guarantee.

Register versioned operation names and the same ordered plan on all producers and workers. Use bootstrap for per-attempt tenant initialization and then for ordered listeners. Change the operation name whenever the meaning or order changes. The envelope checks the step count. Dispatch inside the Laravel transaction for after-commit delivery. A post-commit broker error requires reconciliation. A crash or checkpoint error after an external effect requires reconciliation. Use the dispatch ID and step as the application's idempotency key. A retry requires an acknowledged transport release recorded in the registry. Early redelivery waits up to one second for that record before failing closed. Keep replay and step records across restarts. The standalone driver rejects native model jobs and embedded workflows. Advanced batch and chain support stays in Phase 5.

### Stores and files

Use Store::memory for one shared in-process instance, Store::sqlite for central infrastructure or a file bound to one tenant, or enable the redis feature and pass a named connection to Store::redis. No second ORM or direct Redis client is required. Cache and session data use separate revision-specific namespaces. Rotation makes earlier data inaccessible. Plan offline reclamation for obsolete namespaces. Global cache operations require explicit central scope. Backing stores and configuration must be trusted and access-controlled.

The lab uses a 1 MiB serialized limit per namespace, 128 keys per bulk request and up to 32 compare-and-set attempts. TTLs span one second to 30 days. Keep clocks synchronized. Locks expire and do not fence external writes. Redis accepts only the adapter's operations and fixed script. Protect the dedicated prefix from external writers and eviction. Each resolver lazily revalidates cached ownership and revision against the registry. Cache outages deny lookup. The cache and session load test starts 1,000 callers per backend and bounds concurrent writers to eight.

Disk uses rustix 1.1.6, already present in the lockfile, for descriptor-relative access and no-follow opens. Give each disk a dedicated private directory under trusted ancestors and a stable suffix. Use single-component object names and bounded local streams. The synchronous stream callbacks run inside the lease. File data follows the stable tenant identity across revision changes. Keep root placement immutable and never recycle identities or files between owners.

### Authentication and diagnostics

Configure Sessions with a dedicated Laravel encrypter, a __Host- cookie name, guard and optional shared issuer. The candidate method returns an identity hint only. Authenticate independently before issuing a session. Mount ResolveDurableTenant before SessionGuard and before any user-dependent middleware. Membership must check live policy and credentials inside the admitted tenant. Read Identity from the request extension. Call SessionControl::logout on the request extension to invalidate the rotated stamp. Use a fresh login on tenant switch.

Cookies rotate on each accepted request with a fixed absolute expiry. Concurrent reuse or a lost response may require login again. Use HTTPS and application CSRF protection. The tested server-side stores are memory, SQLite and Redis. File sessions, stateless cookie-only authentication and arbitrary native session drivers are unsupported. Preferences are immutable application-defined values. Validate application-specific locale and timezone support at provisioning. Context emits only enums and issuer-local opaque tags to a trusted sink.

## Reproduce

Use an empty disposable Redis 7.4.2 instance. The test writes synthetic data. Run from the repository root with Rust 1.100.1.

```sh
cargo fmt --all -- --check
cargo test --locked --no-default-features
cargo test --locked
TENANCY_REDIS_URL=redis://127.0.0.1:6379 cargo test --locked --features redis --test durable_admission -- --include-ignored
cargo clippy --locked --features redis --all-targets -- -D warnings
```
