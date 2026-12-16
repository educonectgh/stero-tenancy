# P0 — framework feasibility and experimental plan

**Status:** proposed for owner review; no experiments have run. **Date:** 2026-12-16.

## Purpose

Validate whether Laravel Rust 0.4.0 provides the public extension points and isolation primitives needed for a safe, independent tenancy package. Discardable laboratory code is not the package. The [research report](research/Rust_Tenancy_Technical_Research_Report.md) is our source and requirements baseline; use its parity IDs and security invariants SEC-01–12 when recording results.

## Environment and fixtures

- Pin `laravel-rust = "=0.4.0"` after checking the published manifest and exact selected feature names. Record the actual Rust version satisfying the manifest, target, registry checksum and committed Cargo.lock; validate with `cargo test --locked` once a project exists.
- Prefer GitHub-hosted CI with reproducible commands, minimal permissions, pinned workflow action revisions, timeouts, no production credentials and no automatic publishing. Check CI availability and resource limits first. Local execution is a useful optional counterpart, not a requirement.
- Start with SQLite for fast deterministic structural tests. Then prove PostgreSQL isolation and row-level security on a real isolated database service. Other engines require later dedicated conformance tests.
- Central registry plus two synthetic tenants A and B. Each owns a student record with the same local ID (1) and different marker (A-only/B-only). Include tenant generation, explicit central/operator capability and unauthorized contexts. Never use real school records.
- Use barriers or controlled synchronization for concurrency; repeat cases without sleeps as correctness assumptions. Preserve denied-operation evidence without leaking fixture secrets. Negative controls should fail when a required guard is removed.
- No production application changes and no changes to upstream repositories without a separate reviewed proposal.

## Experiment sequence

| ID | Question and proposed test | Pass / evidence | Status |
|---|---|---|---|
| P0-E00 | Can CI compile the exact framework release with the minimum documented features? Record registry/toolchain resolution and a tiny compile-and-test fixture. | Actual successful build and locked test command, run ID, commit, toolchain and dependency versions; otherwise explicit blocked/fail record. | Planned |
| P0-E01 | Can a standalone lab provider use public package registration, configuration, service extension, async boot and a route/middleware hook? | Compile, execute and assert provider lifecycle order and registered service access. Negative boot/config test. No unpublished or private framework APIs. | Planned |
| P0-E02 | Can two named DBs be registered, selected temporarily and restored without modifying the process-wide default? | Same-ID markers correct for A/B, central scope restored; failed registration/connection documented; no globally shared default mutation. | Planned |
| P0-E03 | Does tenant identity stay immutable across nested, sibling and cancelled futures and explicit task propagation? | Deterministic join/select, nested central capability, cancellation, panic and detached-task tests; no identity/memo leakage. Distinguish framework context from proposed own scope. | Planned |
| P0-E04 | Can normal ORM, named connections, relations, transactions and streaming be protected, including stale model/handle access? | Cross-tenant and stale-generation operations denied at all tested paths; hook coverage table and unresolved paths explicit. Lease/pool lifetime validated in cancellation. | Planned |
| P0-E05 | Can PostgreSQL RLS actually prevent row access and writes under a non-owner constrained application role? | Real DB with A/B duplicate local IDs and scoped composite relations; missing/wrong scope denies; read/write policy and marker reset tests (rollback/cancel); operator privilege separate. No BYPASSRLS claim for platform roles. | Planned |
| P0-E06 | Can cache, Redis, files and sessions be safely scoped through public adapters? | Isolation for equal keys, locks, flush, path traversal, copying/streaming, session mismatch and middleware order; document unhookable APIs. | Planned |
| P0-E07 | Does tenant scope exist before queued model restoration and failure hooks? | Record actual decode/middleware ordering; compare an ID-only envelope; test retries, after-commit, batch/chain and failure contexts; propose upstream hook if necessary. | Planned |
| P0-E08 | What happens under concurrent load, cancellation and pool eviction? | Repeatable measurements with environment, workload, pool limits, latency percentiles and failure rate. No arbitrary throughput or production capacity claims. | Planned |
| P0-E09 | Which framework gaps need public adapters or upstream contributions? Review relevant existing crate designs and licenses without adopting them by default. | Gap table with reproducible references; verify applicable options against same tests; engine/SQL Server support path and accepted decision proposals. | Planned |

An experiment can uncover a framework limitation and still be a useful result. PASS means its defined assertion succeeded, not that every feature of that subsystem is safe. A failure, blocker or incomplete coverage is recorded rather than silently fixed by weakening the expected assertion.

## First spike: E00 and E01

### Hypotheses

1. The framework's published 0.4.0 crate builds with a reproducible supported toolchain and explicit features.
2. A separate package or workspace member can integrate through documented public provider contracts, register a service/config and run an application lifecycle hook.
3. Invalid configuration can fail application boot deterministically; registration can be observed through supported interfaces without mutating process-global tenant state.

### Source anchors

Examine the pinned [manifest](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/Cargo.toml), [provider source](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/foundation/provider.rs) and applicable provider examples/tests before writing code. Record exact feature names and method signatures from primary sources. The report's section 3.2 is a hypothesis inventory, not proof of supported API use.

### Expected outputs

- Minimal disposable experiment directory (no tenancy engine).
- One bounded CI workflow or equivalent repeatable verification command.
- Compiler/lockfile/run evidence, provider assertions and failed-boot case.
- A completed experiment record using [template](../experiments/records/TEMPLATE.md).
- A decision note: feasible as public provider, feasible with an adapter, or blocked and why.

## P0 exit gate

1. Reproducible environment, actual test evidence and coverage gaps recorded.
2. Safe structural scope, named-connection/transaction guarding and stale handles demonstrated or blocked explicitly; no unsafe hidden fallback.
3. Real PostgreSQL role/RLS feasibility, major resource and queue ordering experiments documented.
4. Framework extension/opportunity analysis, alternative designs and unresolved SQL Server support mapped.
5. Proposed ADRs for scope, database enforcement, job strategy, package topology/framework compatibility, upstream/license, and supported engines reviewed by the owner.
6. Evidence-based revision of the feature matrix and production implementation roadmap.

No production feature code starts simply because a calendar milestone elapsed. The owner approves the reviewed P0 conclusions and chooses how to handle unresolved release blockers.
