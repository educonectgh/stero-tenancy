# ADR-002 — Authorized tenant execution and asynchronous scope

- Status: **Proposed** — review together with [ADR-001](0001-tenant-identity-and-model-contracts.md).
- Date: 2026-12-18
- Owner/reviewer: EduConect Ghana
- Related requirements: CTX-02–04/13, OPS-15/16, TEN-01–05; future CTX-01/06/07/10, DB-02/21/22, OPS-01/03/05, RES-18; SEC-01–05/07/09–12.
- Baseline: [SPEC.md](../../SPEC.md), Laravel Rust 0.4.0 and pinned Stancl versions.
- Feasibility: P0-E03 unresolved; E00 initial build only.

## Context and evidence

A tenant record identifies but does not authorize work. Multiple asynchronous futures may run within the same task, move between worker threads, suspend, nest, or be cancelled. A shared mutable current-tenant marker, or restoration performed only after an awaited callback completes, can expose another tenant's resources. We need a manual execution contract which will also support automatic mode later.

Primary sources inspected on 2026-12-18 (source-level findings, not executed package tests):

- Laravel Rust [Context: definition](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/context/mod.rs#L37-L76) and [capture/scope](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/context/mod.rs#L497-L553) use a Tokio task-local, but cloned Context values share application/request state, mutable context values, locals and memos. Capture also retains database defaults and transaction callbacks. The [public facade](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/context.rs) and [test source](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/tests/context_values.rs#L462-L483) document sharing and raw-spawn behavior. The [once implementation](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/context/once.rs) shares memoized results and even computations by a compute type and hashed key in the same context; this is not a security boundary.
- The framework's [task source](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/task.rs) and [public task facade](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/task.rs) carry the framework context into spawn; map interleaves futures in the caller task. Dropping a join handle detaches work; already-started blocking work cannot be aborted. Carrying Laravel context is not carrying tenancy authority.
- The native [database defaults](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/db/defaults.rs) are scoped to a future. Upstream [test source](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/tests/database_management.rs) includes concurrent defaults, nested restoration, panic/timeout and raw tasks using the ordinary default. Selection is not enforcement.
- Tokio [LocalKey](https://docs.rs/tokio/latest/tokio/task/struct.LocalKey.html) and [TaskLocalFuture](https://docs.rs/tokio/latest/tokio/task/futures/struct.TaskLocalFuture.html) describe a value bound to execution of a future. The pinned [Laravel manifest](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/Cargo.toml) uses Tokio 1.x. Exact resolved version and behavior must be validated in our own locked tests; current Tokio API docs do not establish a new dependency pin.
- [Stancl v3.10.1](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Tenancy.php) and [v4 snapshot](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Tenancy.php) expose initialize, end, central and multi-tenant work. v4 adds explicit reinitialization and try/finally run restoration, but expressly does not restore tenant after a central callback throws. Our spec requires restoration on failure; do not reproduce a mutable PHP manager or that exception behavior.
- [E00 CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/49876715550) succeeded on the first resolution using Laravel Rust 0.4.0 and Rust 1.99.1. It did not exercise a tenancy scope, registry, database query or authorization. Committed-lockfile repeat and E03 are outstanding.

## Alternatives

| Approach | Assessment |
|---|---|
| Mutable global/thread-local tenant | Reject: unsafe with interleaved futures/thread migration; a mutex does not solve scoped authority. |
| Tenant ID stored in Laravel context locals/values | Reject as authority: shares mutable state and memos; scope inheritance and serialized values do not grant security. |
| Explicit scope argument everywhere | Strong and inspectable; less ergonomic for current-tenant helpers or automatic mode. Use validated ownership at sensitive operation boundaries. |
| Dedicated immutable future-local scope, with explicit admission checks (recommended) | Convenient current scope and lexical restoration independent of shared framework state; requires explicit propagation and lifetime/freshness enforcement. |

## Proposed decision

Use an **immutable execution snapshot bound to the future currently executing**, with independent authorization and protected resource admission. Prefer safe Tokio scoped-future primitives; do not hold a mutable ambient guard across an await. The snapshot is immutable; separate synchronized state may manage closure, revocation and leases. No second runtime, framework fork or final public API is selected.

### 1. Authority and execution modes

| Mode | Meaning |
|---|---|
| Unscoped | No tenant or central business authority; public non-protected work remains possible. |
| Explicit central | Separately authorized central actions only, limited to their registry/application and permissions. |
| Explicit tenant | One canonical owner (ADR-001), current lifecycle incarnation, and limited grant for that execution. |

The application supplies trusted actor and policy decisions (member, operator, service principal, etc.), not hardcoded roles. The package controls validated authority: no caller-supplied flag, ID, copied record, header, log value or captured snapshot can mint, widen or revive a grant. This is a trusted application extension contract, not a sandbox for arbitrary hostile Rust code.

Entry resolves a validated candidate using a narrowly authorized central registry operation, checks actor, target, lifecycle freshness and permitted action, then initializes execution. Lookup permission is not registry administration. Tenant operations may use explicitly authorized central infrastructure (registry/queue state), not blanket central business privilege. A matching active scope is necessary but not sufficient: the resource boundary must independently check target ownership, allowed action and current freshness before admission. Handlers still enforce business authorization. Wrong explicit target or stale handle denies; it never switches tenant silently.

### 2. Lexical lifecycle

- Invalid ID, missing authority, inactive tenant, unavailable registry or failed initialization denies before user work and never falls back to central. Use distinguishable internal outcomes and safely redacted external errors.
- Current lookup observes the immutable mode of the currently polled future; absence is explicit. Parent scope stays unchanged while child executes/suspends. No mutable global setter, shared framework tenant field or default connection as authority.
- Same-tenant nesting requires matching incarnation and fresh compatible grant; only reuse validated resources, never widen access on equal ID. Refresh/reinitialize validates a new record and grant and establishes a fresh immutable child snapshot; no in-place mutation. The proposed compatibility behavior for reinitialize outside tenant mode is a no-op (no scope or authority is created); required-tenant operations still return an error. Exact operation signatures remain open.
- A → B or central nesting requires separately authorized target and transition. The outer ambient authority is suspended for that branch. Restore the original binding after normal result, error, denied entry, cancellation, timeout or unwind; restoration does not revive revoked authority. Cross-scope transaction inheritance is prohibited pending actual Phase 3 guard tests.
- Exit closes new admissions on success, error, timeout, cancellation and unwind. Explicit end, if offered, affects only the owned scope, not siblings/parents. Track completed setup steps; on partial failure release in reverse exactly once, quarantine uncertain resources. Drop provides synchronous logical close/release, not an awaited async destructor or rollback of external effects. Async cleanup/reconciliation must complete before a resource can be reused; process crash/abort requires recovery, not an unwind guarantee.

### 3. Propagation and diagnostics

Ordinary awaits, same-task join/select and concurrent mapping follow the future, not its thread or task alone. Support explicit propagation into joined async children with bounded lifetime; children cannot widen delegated grants. Parent exit closes dependent admission even if a child handle is detached. Raw Tokio spawn and framework-only spawn confer no tenancy authority. A deliberately scoped child future can run on a compatible runtime only after validating authority and lifetime.

Defer protected detached/background, blocking, streaming, WebSocket and worker paths until safe ownership and cleanup are demonstrated; unsupported protected operations deny. Independent longer-lived work must obtain fresh authorized entry, not revive a completed request. Running blocking work or streams keep leases until actually finished; no premature resource reuse.

Keep tenant-sensitive memos local to the authorized execution or keyed by validated owner, incarnation and all authority-dependent inputs with equality checks. Do not trust shared Laravel once/locals or memoized authorization as current permission. Structured trace/error metadata follows the executing branch, not mutable shared request tags; redact secrets and preserve originating branch information on failure after restoration.

### 4. Freshness and operation admission

Scope lifetime and tenant incarnation/revision are independent. Closing a scope invalidates dependent grants even if the tenant remains active. Security-relevant lifecycle changes, credential/authority revocation or delete/recreate invalidate stale grants without reusing markers. Exact persistent freshness representation remains undecided.

First slice: use a synchronized authoritative synthetic registry; check active status, generation and relevant policy at entry and every new protected operation. Admission and revocation must have a defined ordering, proved atomic relative to simulated registry mutation or by an equivalent fence. New admission using stale authority after a committed change denies; authority-source outage denies. A local TTL or a check followed by unguarded access is not a strong distributed guarantee. Real adapters later must prove sensitive-boundary freshness and admission ordering even when invalidation delivery fails, or remain unsupported.

An admitted operation may drain under its original ownership and an explicit lease, according to the documented resource policy. Revocation stops new admissions; it does not undo external writes already admitted. Destruction/reassignment must wait for safe drain/quarantine so an old operation cannot affect replacement resources. Do not claim global atomic revocation or backend security from an in-memory fixture.

## Acceptance tests for the first slice

The following clarify existing SPEC.md criteria; all are proposed/unexecuted. Use synthetic A/B tenants, same local IDs with distinct markers, central and restricted actors, deterministic barriers and no production data.

| ID | Trace | Observable result |
|---|---|---|
| S01 | CTX-02/03, SEC-02 | Unscoped current absent; required access denies. Authorized central/A works; missing/conflicting/inactive target, copied record, stale grant and unauthorized central/B have zero protected side effects. |
| S02 | CTX-03/04, SEC-03 | Nested same-tenant, authorized B and central restore A/unscoped after result/error/denial. Refresh establishes new validated snapshot; invalid refresh denied, no privilege widening. |
| S03 | CTX-13, SEC-01/03 | Interleave A/B in same-task join/select and multi-thread runtime; test construction before polling, suspension, resumption, same memo key and branch traces. At least 1,000 concurrent synthetic operations; zero incorrect owner markers or side effects. |
| S04 | CTX-04, OPS-16, SEC-03/04 | Drop pending scoped future, select losing branch, abort/join, controlled timeout and panic unwind after known entry. Parent/sibling restored; scope closes and releases exactly once, old snapshot/handle denies. Include partial setup when implemented. |
| S05 | CTX-13, SEC-04 | Explicit joined async child has its limited authority; raw and framework-only spawn have none. Detach child then end parent; new admission fails, admitted fixture work retains lease until done. Unsupported longer-lived paths deny. |
| S06 | TEN-01, SEC-05/12 | Race admission and simulated retirement/recreation/revocation; after commit stale admissions denied, admitted operation retains owner until drained, B unaffected; registry outage denies. Later prove real persistent and two-node isolation. |
| S07 | OPS-15/16, SEC-11 | Concurrent independent fixtures; sanitized denial/error trace identifies actual branch even after restoration; no secrets. Negative controls for disabled scope/authority/freshness guards demonstrate detection. |

Record commands, exact toolchain, resolved lockfile, commit, runtime/CI output and limitations. E03 can be answered by these actual package tests; add a separate focused spike only if necessary. No requirement is verified by this ADR.

## Approval and first implementation

Owner reviews ADR-001/002 together, E00 limitations and E03 test approach, and explicitly authorizes Phase 1, including runtime/dependency approach and temporary private crate configuration. Review the P0 gate in SPEC.md; passing a build does not establish security.

Propose one private library crate initially (working name `rust-tenancy`, publishing disabled, final name/license/distribution undecided). Rust edition 2024, minimum 1.99; pin test toolchain to observed 1.99.1 and Laravel Rust exactly 0.4.0 when integrated. Justify any direct Tokio 1.x dependency/features against the framework and locked resolution; no extra ORM. GitHub Actions is the demonstrated build route; use a verified local runner if available. Preserve/review the lockfile and repeat locked tests; record format/lint/test results, not presumed success.

Start with typed key/canonical identity validation and minimal in-memory authoritative test registry; implement authorized future scope and deterministic cleanup/freshness tests in small increments. No HTTP, production DB provisioning, queue adapters or speculative module hierarchy yet. Later add remaining Phase 1 requirements before its exit gate. Routine implementation design/test choices do not require further up-front planning documents.

## Consequences and risks

Explicit authority plus scoped lookup balances ergonomics and safety. Task-local selection is not a sandbox; later native DB and resource integrations must enforce all supported access paths. Lease drain may delay deletion or reuse. Reopen the decision if deterministic scope tests fail, revocation cannot be made safe, or native integration exposes an unguarded path. Public signatures, grant representation and persistent fencing mechanics remain implementation choices.

## References

- [ADR-001](0001-tenant-identity-and-model-contracts.md), [SPEC.md](../../SPEC.md), [test guidance](../../tests/README.md), [historic feasibility plan](../P0_EXPERIMENT_PLAN.md).
- [Research report](../research/Rust_Tenancy_Technical_Research_Report.md), §§3.3, 5.1, 6.1–6.3 and 7.
- Pinned upstream sources above.
