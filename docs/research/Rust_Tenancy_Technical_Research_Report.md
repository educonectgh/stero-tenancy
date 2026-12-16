---
title: "Rust-native tenancy for Laravel"
subtitle: "Consolidated technical research, requirements and architecture review"
author: "Prepared for EduConect Ghana"
date: "16 December 2026 • Research baseline 1.0"
---

# Report guide

- Executive review and evidence boundaries
- Chapter 1 — Reproducible baselines
- Chapter 2 — Stancl Tenancy source and behavior
- Chapter 3 — Laravel Rust 0.4.0 technical audit
- Chapter 4 — Existing Rust packages: build versus contribute
- Chapter 5 — Requirements and architecture
- Chapter 6 — Threat model, quality requirements and verification
- Chapter 7 — Implementation roadmap and decision gates
- Chapter 8 — Future application migration strategy
- Appendix A. Traceable feature parity matrix (130 requirements)
- Appendix B. Primary sources and pinned source manifest (103 files)

# Executive review

**Recommendation: proceed with a Laravel Rust-first, Rust-native tenancy package, but do not start production implementation until the isolation feasibility gates pass.** A class-by-class PHP port would miss the most important problem: multiple asynchronous operations in one process may belong to different tenants.

The purpose is to support the public functional surface of Stancl Tenancy v3 and the audited v4 development snapshot, using Laravel Rust's models, database, middleware, cache, storage, queue, event and console facilities. The package should be suitable for school management SaaS and other applications, not merely a migration shim. No PHP or Go is required at runtime.

The framework baseline has changed since our earlier discussion: Laravel Rust **0.4.0 was published December 16, 2026**. The tagged source declares Rust 1.99, edition 2024, and matching 0.4.0 subcrates. Stancl v3.10.1 is the latest stable release found; v4 is a separate development target. Existing community Rust tenancy packages are useful comparators, not certified replacements.

| Decision | Recommendation | Basis |
|---|---|---|
| Functional baseline | Public v3.10.1 behavior plus pinned v4 additions; track separately | S1–S5 |
| Framework | Laravel Rust =0.4.0, Rust 1.99+, Cargo.lock for experiments | L1–L3 |
| Security | Explicit, immutable per-future tenancy, failing closed without authorization | L4–L7, C1–C3 |
| Database | PostgreSQL structural isolation first, then shared/RLS and schema; retain SQLite, MySQL/MariaDB and v4 SQL Server goal | S3–S5, L5–L6 |
| Existing crates | Evaluate contribution/reuse, especially Tenantry and laravel-tenancy-rs; not a hard dependency today | C1–C5 |
| Architecture | Compact independent core, Laravel integration, optional adapters | Proposal |
| Release | Feasibility → implementation → adversarial tests → pilot → v1 | Proposal |

**Go/no-go:** GO for an isolated proof of concept and specification refinement. NO-GO for a production migration or full-parity claim. No implementation or live data migration was started.

## Evidence and audit boundaries

Official docs, manifests, pinned source trees, selected implementation files, and named test source files were examined. Appendix B lists 103 distinct retrieved files at the pinned revisions, including tests and config. Full trees were inventoried, but not every file was read line by line. No test suite, compiler, database cluster or benchmark was executed. The report distinguishes documented or source-visible capability from a proposal and a verified runtime guarantee. A feature is not implemented by this project just because another package implements or tests it.

Public package behavior and public integration guidance are in scope. Paid sponsor-only tutorials, commercial products, source of unrelated PHP plugins, and private apps were not available. Underlying tenancy use cases are mapped where practical; recreating third-party products is not a parity requirement. Confirm specific commercial integrations when an actual app requires them. The unreleased v4 surface can change; re-diff before freezing scope.

# 1. Reproducible baselines

| Source | Version / pinned revision |
|---|---|
| Stancl stable (S1) | v3.10.1; c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526 |
| Stancl development (S2) | master snapshot; 0b3ab816a0d32783e4a59768b637ceb4a19863fd |
| Laravel Rust (L1–L3) | v0.4.0; 4271251a0a4839c8698088f9e2f2137289a86450 |
| laravel-tenancy-rs (C1) | v0.5.0; 9fc262e8a46f334be70fcb1302897fb3a3663aa5 |
| laravel-tenantry (C2) | v0.8.1; 1c3e8d81f30d0205f0a7a1b1f876dd210d386f4e |
| laravel-tenants (C3) | 0.3.0 release metadata; inspected main snapshot 55bdc74eb5245f8f037707478a6680fbe7d47efe; release tag not located |
| laravel-tenanted (C4) | v0.6.0; abd2aac6e4b4de22f1aff14d2ca75fa95ed0885b |
| laravel-rust-multitenancy (C5) | v0.1.0; c23e35d521331d17dda03cdd5de335f908f1302c |

Sources are linked in Appendix B. Use immutable tags/revisions and Cargo.lock, not a moving latest link. Evidence: S = observed source/test, D = maintainer docs or release metadata, P = proposal, G = proof/compatibility gap, A = equivalent integration needed. Every matrix row in Appendix A is planned, not implemented. The route column labels Native (existing framework primitive), Wrap (tenant-aware adapter), Build (new logic), Gate (unresolved proof/compatibility), Equivalent (capability rather than cloned PHP API). Priorities are encoded by phase, not exclusions.

# 2. Stancl Tenancy: source and behavior

## 2.1 Central control plane and tenant application

The central context owns the tenant registry, domains and platform administration. A tenant context owns the data and execution of one organisation. Stancl separates database strategy from initiation strategy: shared tables distinguished by tenant IDs, separate physical/logical databases, or PostgreSQL schemas; automatic identification or explicit manual entry. Structural mode minimises changes to normal application code. Shared-table mode relies on model scoping, not arbitrary SQL inherently being safe.

S1's Tenancy.php, TenancyServiceProvider.php, config and generated provider explain the flow. The provider registers contracts and services; a resolver finds the tenant centrally; the tenancy object sets current tenant and emits lifecycle events; the generated application provider wires listeners and database provisioning/deletion pipelines. Bootstrappers affect database, cache, filesystem, queue and optionally Redis. Initialization is separate from provisioning.

| v3 source / test | Observed behavior and implication |
|---|---|
| Tenancy.php; Database/Concerns/TenantRun.php; AutomaticModeTest.php | Switch/current/central/multiple-tenant execution, callback results, same-ID no-op. The v3 central callback restoration path lacks finally; improve exception semantics. |
| Listeners/BootstrapTenancy.php; RevertToCentralContext.php; generated provider | Events trigger configured bootstrappers and reversion. Listener wiring determines interleaving; define public events and deterministic order independently. |
| Database/DatabaseManager.php; BootstrapperTest.php | Create/select tenant connection and purge/restore default. Never globally mutate shared Rust process defaults. |
| Database/TenantScope.php; ParentModelScope.php; BelongsToTenant.php; SingleDatabaseTenancyTest.php | Owned-row default filter in tenant scope; central queries remain unscoped. Parent-based scoping for direct secondary queries, fill tenant on insert, scoped unique/exists validation. Direct child queries without appropriate trait are not scoped; harden. |
| CachedTenantResolver.php; request-data middleware | Tenant and domain lookup cache, invalidation; v3 header/query, v4 cookie/Origin. |
| QueueTenancyBootstrapper.php; QueueTest.php | Jobs retain fixed tenant; central queue omits identity; retries re-enter tenant. |
| ScopeSessions.php; ScopeSessionsTest.php | Stamp session with tenant, reject mismatch; scope before relying on a session. |
| UserImpersonation.php; UpdateSyncedResource.php; ResourceSyncingTest.php | Temporary cross-context auth; selected replicated attributes and mappings, not indiscriminate replication. |

## 2.2 Events and extension contracts

Baseline event groups: tenant/domain creating, created, saving, saved, updating, updated, deleting, deleted; database creating/created, migrating/migrated, seeding/seeded, rolling-back/rolled-back, deleting/deleted; tenancy initializing/initialized, bootstrapping/bootstrapped, ending/ended, reverting/reverted; synchronization events. The v4 tree adds pending, maintenance, storage-symlink and richer synchronization events.

Preserve semantic hooks, payloads and phase ordering, not ordering incidental to PHP listener registration. Feature extensions register at application boot; a bootstrapper establishes resource bindings at entry; resolver identifies a tenant; DB manager provisions/deletes; app supplies custom tenant/domain contracts. Rust traits and typed inputs replace PHP macros, facades and dynamic traits while retaining extensibility.

## 2.3 v4 functional additions and changes

S4/S5's v4 materials are still evolving. The source inventory confirms new bootstrappers, commands, models, RLS, routing and synchronization modules.

- Early identification before tenant-dependent dependencies; central/tenant/universal route modes, route cloning and path parameters.
- Postgres RLS, table/model policy generation, constrained roles, connection hardening; SQL Server normal and permission-controlled managers.
- More ID generators, single-domain records, configurable lookup columns, resolver cache, cookie and Origin matching.
- Pre-provisioned pending tenants, atomic claim and conditional retry, rollback on failure, age/quantity cleanup and pending-aware commands.
- Tenant-specific DB sessions/cache, cache prefix and tags, config, mail, root URL and URL generation, broadcast configuration/channel prefixes, log channels, Scout prefix, persistent queue options.
- Parallel migration/rollback/fresh, schema dump/prune, skip-failing, tenant filters, interactive commands and exit codes.
- SQLite memory separation/companion file removal, ATTACH protection, permission-controlled DB users, storage lifecycle and assets.
- Resource syncing rework: attach/detach both directions, global IDs, creation/update field sets, polymorphic maps, deletion/restoration and mapping cleanup.
- Enhanced maintenance, impersonation, Vite integration, tenant URLs.

v4 Tenancy.php uses finally for run and multi-tenant iteration, skipping remaining tenants on a thrown exception. Its central callback deliberately may stay central when an exception escapes. We propose lexical scoping restoring outer scope regardless of error, while reporting central errors correctly. This is an intentional behavior deviation for safety. PendingTenantsTest exercises double claim, rollback, filters and pending command selection. InitializedBootstrappersTest covers selective reversion. RLS/PolicyTest is a policy behavior reference.

## 2.4 Functional parity definition

Support actual application capabilities and documented customization, not PHP class names, PDO, Eloquent internals, Artisan syntax, dynamic globals or process forking. Map PHP integrations to functional Rust equivalents. Where no native equivalent exists, mark an adapter gap; do not silently remove functionality. SQL Server is a real v4 feature and cannot be declared complete without a driver/ORM strategy.

# 3. Laravel Rust 0.4.0 technical audit

## 3.1 Framework and dependencies

The tagged manifest confirms workspace crates for core, database, cache, events, HTTP, Redis, queue, schedule, search, workflows, etc. The public Laravel facade brings these together on Axum 0.8 and Tokio; serde and tracing are present. A package should disable unnecessary default features and enable the application-selected database driver; prefer public framework exports over internal version-coupled crates.

Correction to earlier research: the 0.3 upgrade guide states that Laravel Rust removed the SQLx-based dual API in favour of a unified connection/transaction API over tokio-postgres, mysql_async and rusqlite. **Do not introduce a second ORM or SQLx stack for normal Laravel models.** SQL Server may need a separate Rust driver pending framework support. The tagged 0.4 guide changes validation choice-array syntax, ULID representation to lowercase (old uppercase keys and FKs need coordinated migration on case-sensitive engines), and remember-me expiry behavior.

## 3.2 Integration and gap analysis

| Subsystem | v0.4.0 source or docs | Gap / recommendation |
|---|---|---|
| Package provider | src/foundation/provider.rs: config, register, async boot; L3 | Register immutable settings, central migrations, providers, extensions, middleware and commands. Fail boot on invalid security config. |
| Context / tasks | crates/core/src/context/mod.rs, values.rs, task.rs; tests/context_values.rs | Framework context is task-local, but cloned context shares mutable values and request memos. Independent immutable scope is necessary. |
| DB manager | crates/database/src/db.rs; core/db/defaults.rs; tests/database_management.rs | Dynamic lazy registration and future-local defaults; never use process-wide set_default_connection during tenant execution. |
| ORM | database/src/model/query.rs | Explicit named models and models loaded earlier may retain connection. Enforce current tenant/generation/privilege beyond default selection. |
| Query guards | database/src/db/diagnostics.rs | before_executing and before_starting_transaction can reject. Bind values usually hidden; cannot reliably prove all shared predicates from SQL text. Use RLS or checked APIs. |
| DB pools/options | db/pools.rs; config/database.rs | Timeouts, initialization and password provider available. Need aggregate cap, explicit leases/credential generation, stale-handle guard. |
| Cache | cache/src/cache/store.rs, cache.rs; tests/cache_extensions.rs | Custom store wrapper and registration available. Wrap bulk ops, CAS, locks, memo, flush; prefix alone insufficient. |
| Storage | src/storage.rs; L3 file storage documentation | Scoped disk wrapper, list/stream/URLs/copy/move. Verify whether all default helpers can be intercepted. |
| Sessions / auth | crates/http/src/session/middleware.rs; src/session/mod.rs | Scope before tenant auth/session/binding. Explicit membership, session store/cookie isolation. |
| Queue | queue/src/queue/payload.rs, job.rs, models.rs; tests/queue_models.rs, queue_middleware.rs | Payload retains framework context; job restored before job middleware. Middleware alone cannot secure all model rehydration. Need envelope or prior-decode hook. |
| Events / schedule / workflows | Published manifest, provider and queue source | Distinguish infrastructure and business events; immutable execution scope/ID re-resolution. Workflow integration needs proof. |
| Migrations | database/src/db/migrations.rs and schema_dump.rs | Primitives exist; per-target public invocation, ledger, locks, failure aggregation need verification. |
| URLs / broadcast / search / mail / config | Manifest and official docs; v4 feature list | Scoped overlays, trusted URL/channel/tenant key, mail creds and tracing. Full automatic helper integration unproven. |

## 3.3 Critical findings

**Context and concurrency.** Context::current captures DB defaults and transaction state; cloned contexts share values and once memos. Source tests include same-context tasks sharing values, while database_management tests verify different future-local defaults. Raw tokio::spawn does not automatically carry the Laravel context. Nested operations or concurrent branches in one request must not mutate a shared JSON tenant marker. Use a dedicated immutable future-scope Arc with tenant identity, generation, permissions and leases. Tenant-sensitive memoization needs tenant/generation keys; tenant logging must be branch-specific tracing, not a global JSON mutation. Test join/select, nested scopes, cancellation, unwind, detached tasks and response streaming.

**Connection ownership.** A scoped DB default solves selection, not all access control. Explicitly named or previously loaded models can retain connections. Use manager before-query and transaction hooks to guard ownership of the target connection, including stale generations; central registry/queue/batch/failure/administration must use explicitly named, authorised resources. Use unique opaque generation-qualified connection names, never a reusable connection called tenant, never replace a connection while work can retain it. Leases cover requests, transactions, streaming cursors and spawned jobs. Evict only idle pools; budget aggregate pools/socket count, not merely one pool's max. Reject cross-context transactions unless explicit independent transactions with no atomicity promise; prove guards on all execution paths.

**Jobs and rehydration.** v0.4.0 job.rs 339–422 shows restoration of job from payload occurs before job middleware selection. Model restoration, failed hooks, chain, batch and uniqueness operations deserve separate tests. Logged and hidden context values are serialized; hidden means not logged, not a secret or authenticated authority. Use versioned ID-only envelope with tenant identity/generation, job type and idempotency key; fetch fresh registry, validate lifecycle, establish scope then load models. Explicitly scope failure hooks. Use ordinary framework model-bearing jobs only after a pre-restoration hook or other safe equivalent is proved. Protect producer access, sign envelopes across trust boundaries; never send DB credentials. Preserve transport centrally. Cover after-commit dispatch, retry, delayed/sync, batch/chain, requeue, schedule/workflow.

**Shared data.** PostgreSQL row security restricts rows independently of developer query filters, but owners, superusers and BYPASSRLS can bypass. Use non-owner constrained application role, explicit central operator credentials, appropriate SELECT/INSERT/UPDATE/DELETE policy including write checks, missing tenant denies, scoped composite keys/FKs, and verify all tables. Set tenant marker transaction-locally only inside a controlled transaction or use isolated role/pool; prove reset on rollback/cancel. Protect security-sensitive session settings from arbitrary application SQL. MySQL/MariaDB/SQLite shared tables require typed scoped query/repository + compound constraints and conservative before-query rejection. Do not promise RLS-equivalent security against unrestricted SQL.

**SQL Server.** Stancl v4 includes SQL Server managers; Laravel Rust 0.4.0 offers PostgreSQL, MySQL/MariaDB and SQLite dialects. Research a public upstream driver or independent Rust adapter with equivalent model/query and migration behavior. Until verified, SQL Server stays a genuine v4 parity blocker.

# 4. Existing Rust packages: build versus contribute

Five releases compared. Versions are published package versions, not repo main. All currently verified dependencies predate Laravel Rust 0.4.0. Static tests are not security certification.

| Candidate | Published compatibility | Observed approach | Limitations / value |
|---|---|---|---|
| laravel-tenancy-rs 0.5.0 (C1) | ^0.3 | Closest v4 breadth: DB/schema, shared scopes, RLS, provision, jobs, config, impersonation and sync; leases | tenancy.rs 917–918 explicitly warns against using concurrent callbacks in one context. Shared Model.query/find/relations unscoped unless using explicit entry point or RLS. Good parity reference; adoption requires redesign and upgrade. |
| laravel-tenantry 0.8.1 (C2) | ^0.3 | Scoped execution, shared-table API, SQL guard, structural/hybrid, test suite | Strong guard and ownership ideas; check inspects SQL and not all parameter values. Verify guard behavior and driver version. No established complete v4 parity. |
| laravel-tenants 0.3.0 (C3) | ^0.2, exact 0.2 internals | DB-per-tenant, scoped lease, isolated users, custom domain addon | Focused, not full shared-row breadth; main source fallback by connection may lack lease for framework spawns. Main snapshot not release tag. |
| laravel-tenanted 0.6.0 (C4) | ^0.3 | Structural isolation, SQLite-first, authorisation, scoped cache/storage/queues | Deliberately excludes shared-table/RLS. Useful auth, spoofing, memo, symlink and deleted-job tests. Verify scope/manager approach. |
| laravel-rust-multitenancy 0.1.0 (C5) | =0.1.4 | Broad automatic bootstrappers, shared & structural, commands, features | Older pin, stated feature gaps; scope and database source reviewed. Upgrade and runtime verify before reuse. |

A similarly named laravel-rust-tenants API entry at 0.1.0 surfaced, but its crate manifest/repository identity could not be independently resolved. It is not counted as an additional verified release candidate.

C1 tests/connection_cap.rs covers idle LRU, active leases and stale releases; tests/run_restore.rs covers restoration under failure/transaction pressure; tests/postgres.rs demonstrates RLS. C2 crates/guard/src/lib.rs and tests/guard.rs cover unscoped SQL, tenant movement and upsert conditions. C3 tests/isolation.rs checks per-tenant database user reachability and compensation. C4 tests/security_hardening.rs names cases for forwarding spoofing, session selection, stale jobs, memoization and symlink boundaries. C5 bootstrappers/scope.rs demonstrates assembly via scoped resource guards.

| Option | Assessment |
|---|---|
| Adopt C1 unchanged | Broad but incompatible exact baseline, documented concurrency constraint; no. |
| Contribute to C1/C2 | Worth investigating; reuse proven pieces, avoid duplication if ownership and behavior align. |
| Original compact core + interoperable adapters | Recommended direction: control isolation semantics and framework upgrades; higher cost. |
| Build separate framework or ORM | No: duplicates Laravel services and adds maintenance. |

Do not fork or publish yet. A short comparative spike after research is the right time to determine whether to contribute or build independently. Verify each reused file's license and preserve required notices. Proposed project license MIT because Stancl and Laravel use permissive licensing; final name/license remain open. The published Laravel Rust README says it accepts issues for externally proposed changes rather than ordinary outside PRs; request necessary public hook changes through that process (L1).

# 5. Requirements and architecture proposal

## 5.1 Core contracts (conceptual, not final APIs)

- TenantId: typed, stable, custom keys and ID generators. Opaque, canonical resource encoding separate from external ID.
- TenantRecord / TenantRepository: central registry, app model mapping, lifecycle, metadata, generation; custom domain record.
- ResolvedTenant: candidate plus resolver evidence, not a permission.
- AuthorisedTenant / CentralCapability: explicit actor/tenant/operation decisions; central privilege is never implied by absence of identity.
- TenantScope: immutable snapshot, generation, resource leases, branch-local memo; distinguish Unscoped, explicit Central, Tenant.
- Resolver: deterministic configurable identification and cache; typed errors and invalidation.
- Bootstrapper: prepare bindings, dependency order, reverse cleanup; synchronous ownership drop and persisted async compensation.
- ConnectionRegistry / DatabaseProvisioner: distinct data-plane connection selection and administrative provisioning privileges.
- TenantCache, TenantDisk, TenantSession, TenantQueue: scoped resource adapters, explicit central counterparts.
- TenantEvent, LifecycleStep, SyncPlan, RoutePolicy, TenantRunner, TestHarness: typed event phases; durable idempotency and extension contracts.

## 5.2 Architecture and crate boundaries

| Crate/module | Responsibility |
|---|---|
| tenancy-core | Framework-independent identity, lifecycle, repository traits, capabilities, future scope, errors/extensions. Tokio scope integration where needed. |
| tenancy-laravel | Public API, service provider, request/job adapters, native database/ORM integration, compatibility. |
| tenancy-laravel modules | DB, migrations, cache, Redis, storage, sessions, queue, resolvers, routes, features, sync, console, testing; feature-gate dependencies. Split crates later only when justified. |
| tenancy-macros (optional later) | Derives for tenant ownership/registration; ordinary trait API first. |
| examples / conformance | Multi-school application: platform admin, schools A/B with overlapping IDs, web/API/jobs/CLI; real DB tests and benchmarks. |

Flow: trusted edge → resolve via central store → check actor and lifecycle → acquire immutable scope and leases → Laravel scoped DB + service access → release lexical scope; persist compensation if external effects remain. Errors before scope prevent business handlers.

Use inspector and authorization policy before opening tenant data resources. Tenant-local user login may need a limited auth scope before business permission; restrict it to identity lookup and verification. Scope before tenant route binding, session retrieval, authorization/validation and controller/handler dependencies. All required bootstrappers must prepare before execution; unwind only completed steps in reverse order. Hold scope through streaming/WebSocket life. Use explicit spawn wrapper with immutable capture/own lease; prohibit detached tenant work by default. Drop of scope/lease is synchronous; do not assume async cleanup in Drop. Durable cleanup is scheduled separately if necessary. Nested scopes and sibling futures never overwrite each other.

## 5.3 Database strategies

- **Structural first**: independent DB per tenant; constrained DB credentials, central registry separate. Cap sockets per process/server. Provision explicitly, never on ordinary request.
- **Schema PostgreSQL**: tenant schema and role, identifier validation/quoting, controlled search_path, revoke cross-schema privileges; test qualified SQL and pool reset.
- **Shared PostgreSQL**: typed scoped query/ownership constraints + RLS, separate central and tenant roles; tests cover raw SQL upserts and policy coverage.
- **Shared others**: checked repositories/scoped builders, compound constraints, native guards. Restrict arbitrary native SQL, no false RLS-equivalence claim.
- **Hybrid extension**: registry selects strategy; moving tenants between strategies is administrative migration with integrity checks, not automatic during request.

Native engines: PostgreSQL, MySQL/MariaDB, SQLite. SQLite file/in-memory, attachment controls and sandboxing require proofs. SQL Server requires an optional driver/upstream gate for v4 parity. Separate admin from data-plane credentials; rotation increments generation, drains and invalidates old resources.

## 5.4 Provisioning and migrations

Proposed lifecycle: Pending → Provisioning → Active → Suspended/Maintenance → Deleting → Deleted, plus Failed/Quarantined for recovery (maintenance can be a ready-state overlay). Use compare-and-swap and audited permission; IDs/generations never reused.

Creation: reserve registry/domain → create admin-owned resource/credentials → migrate → seed → storage/prepared services → health check → commit Active. Store idempotent step progress with resource ownership proof. Retry or compensate safely; if ownership is uncertain do not delete. Atomic claim of pre-provisioned pending tenant. Use durable framework workflow if proven; otherwise minimal durable state/outbox.

Deletion: quarantine, invalidate resolution and tokens across nodes, block new jobs, drain leased resources, backup per policy, remove only authorised tenant resources, retain tombstone/audit. Confirmation/dry-run for destructive ops. Old jobs must not resurrect tenant. Migration runner: explicit filter or all, tenant-specific ledger and lock, bounded concurrency, timeout/retry/report and resumability; seed, rollback, fresh/dump/prune (opt-in), pending filters, skip failures. Do not prune while tenant schema versions diverge. Limit per-server concurrency.

## 5.5 Service isolation

Cache/Redis namespace uses unambiguous encoding of app/tenant/generation, includes locks/multi-key/tags/rate limits/scripts/memo. Tenant flush clears only that namespace (e.g. version bump). Redis queue transport may be explicitly central. Storage roots are immutable: canonical paths, symlink policy, scoped object prefixes/credentials, signed URL and strict public/private policy, leases during streams. Config overlays immutable; tenant secrets obtained from scoped provider, never logged.

Sessions scope before authentication, tenant link and secure cookie/domain policy; regenerate ID when switching. Validate token issuer/audience, membership and policy. Impersonation: privileged, target/actor/domain/audience-bound, short expiry, atomic single use, audited; never permanent membership. Redirect only to validated domain. Standard crypto; no secrets in job payload, URL or logs.

Sync: central stable identity with per-tenant map, designated creation/update fields and approved destination memberships; post-commit outbox, idempotent and versioned propagation, no loops, detach/deletion/restore and mapping cleanup. Document eventual consistency, not cross-DB atomicity, reconciliation and isolated failure. A school staff member linked to multiple schools may sync selected account fields, but each school's permissions and student records remain local.

# 6. Threat model, quality requirements and verification

## 6.1 Security invariants

Tenant identification is not authorization. A tenant token/header/subdomain must never permit data access merely because the tenant exists. Treat HTTP headers, proxy forwarding, Origin, URL params, cookie, query, job data and external IDs as untrusted. Reject malformed/ambiguous/disabled/pending tenants; explicitly choose whether universal routes may run centrally when identity is absent, never when a supplied identity fails validation. Configure trusted proxy hops; normalize domain names and IDN consistently; enforce exact boundary and unique domain ownership. Domain claims should be verified before production routing.

Threats include mistaken developers, malicious or compromised tenant users, stale events/credentials, concurrent scheduling, plugin misconfiguration, database-role bypass, cache namespace confusion, path traversal and untrusted queues. The package cannot protect against a deliberately compromised process with arbitrary privileged DB credentials or unsafe access to every resource; limit credentials, audit administrative operations, and describe this residual risk.

| Invariant | Mandatory negative acceptance test |
|---|---|
| SEC-01: no tenant leakage | Two tenants have same local record keys. Mix 1,000 concurrent requests and same-context joined futures; compare all DB/cache/storage/log results against expected owner. Zero cross-tenant matches. |
| SEC-02: explicit scope | Unscoped tenant route/model/connection/transaction, wrong explicit name, malicious stale handle or central fallback fails before protected access. Explicit authorized central works. |
| SEC-03: lexical scope | Nested A/B/central, return Err, panic unwind, cancellation, timeout, partial bootstrap failure; sibling sees its own identity; outer scope restored, leases released; no unexpected completed side effect. |
| SEC-04: async propagation | Framework spawn, raw spawn, blocking task, stream, WebSocket, scheduled/worker task. Supported wrapper carries same generation/lease; unsupported raw task fails closed. |
| SEC-05: lifecycle | Delete/recreate race, pending claim race, stale cache and job envelope, credential rotate, in-flight lease and stale model. No new protected access using invalid generation; no resurrection. |
| SEC-06: shared rows | SELECT, joins, eager loads, nested queries, raw SQL, INSERT, UPDATE tenant_id, DELETE, upsert conflict, validation and FK attacks; RLS denies unauthorized rows/writes; non-RLS typed path refuses unscoped operations. |
| SEC-07: pool isolation | Cap reached under concurrent workload; no eviction of leased connections, no wrong reuse; checkout/rollback resets role/tenant settings; test read/write replicas. |
| SEC-08: resource isolation | Same cache key/lock/Redis key/object name/URL in A/B; tenant clear/delete/rename/flush cannot affect B. Traversal, symlink, presigned URL and namespace collisions fail. |
| SEC-09: identity & session | Spoofed host/forwarding/Origin, conflicting identifiers, wrong tenant membership, reused session ID, session switch, path injection, impersonation replay. Reject and audit as appropriate. |
| SEC-10: job fidelity | Retry/delete/missing model/failed hook/batch/callback, payload tampering, same local model ID two tenants, worker switching A/B. Decode model only after tenant scope; no central accidental operation. |
| SEC-11: admin & secrets | Invalid provisioning args, destructive command without authorization or wrong target, fake sync event, secret in logs/cache/payload. Deny, redact, retain audit with actor and tenant ID. |
| SEC-12: distributed invalidation | Two app nodes share registry/cache; change domain/status/credentials, send stale task. Strongly validate lifecycle at sensitive boundary, bounded TTL/invalidation plus generation, no stale access. |

These are engineering tests for a sandbox with synthetic rows, not claimed completed results.

## 6.2 Test plan

1. Unit and property tests: identity encoding/normalization, resolver precedence, errors, command filters, database plan identifier validation, tenant key namespace collision, lifecycle state machine, idempotency and signature expiration. Compile-fail tests enforce capabilities where practical; fuzz input parsing and SQL guard predicates.
2. Source-derived conformance: reproduce v3 AutomaticModeTest, BootstrapperTest, QueueTest, SingleDatabaseTenancyTest, ScopeSessionsTest, ResourceSyncingTest; v4 PendingTenantsTest, InitializedBootstrappersTest, RLS/PolicyTest and migration/route tests. Test every matrix row, not just positive paths. Document intentional deviations.
3. Real-engine integration: PostgreSQL DB/schema/shared/RLS, MySQL and MariaDB separately, SQLite file and memory. Run identical acceptance contract where engines support it; SQL Server when driver gate passes. Use testcontainers or ephemeral CI services. Verify grants with distinct real roles and no privileged test bypass. Redis and object storage real-driver integration; fake storage is not sufficient to prove S3 policy.
4. Concurrency and failure injection: deterministic barriers, multi-thread Tokio, same-task joins, aborted futures, panic, exhausted connections, network failures, crashed provisioning/rollback, retries and replay, cache invalidation across processes. Model lifecycle actions with property tests; consider Loom for narrow synchronous state/lease logic, not as a replacement for async integration.
5. Application-level end-to-end: two school tenants, student ID collisions, central admin, login/logout, school switch and denied membership, fee/exam resource privacy, uploads/downloads, queued report/export, migration, deletion and recovery. Synthetic data only.
6. CI: pinned Rust & Laravel versions, format/lint, test, docs, feature combinations, cargo-deny/audit-style dependency review, license notices, minimum supported Rust, negative tests and migration compatibility. Independent security review before release. No numerical throughput target is a promise until measured.

## 6.3 Provisional measurable quality targets

- Safety: zero observed cross-tenant accesses in the required deterministic and stress suites; all security invariants pass for configurations declared supported. No unsafe fallback on failed init.
- Test coverage: every required feature row has at least one executed acceptance test linked to its ID; every isolation row has negative tests. Code-coverage percentage alone is insufficient.
- Performance: measure native Laravel no-tenancy baseline and selected design under identical hardware/driver data. Proposed initial goals: p95 overhead <10% on cached lightweight HTTP requests (also report absolute time), bounded active pools under load, no uncapped per-tenant task creation. These are targets, not measured results. Compare cold resolver, cache hit, warm DB pool, cold pool, parallel migrations, queue throughput and memory/socket count at 10/100/1,000 tenants. Record median/p95/p99, throughput, DB saturation, CPU/RSS. Make limits configurable.
- Reliability: worker/provisioner restart recovery, idempotent replay, graceful drain, bounded timeout/retry/queue backpressure. Fail boot for contradictory config, redact errors, map not-found/forbidden/unavailable without leaking registry information.
- Operational: expose audit event actor, tenant/version, action, outcome and trace; metrics distinguish errors and saturation without publishing high-cardinality sensitive labels by default. Export migration status, pool count, failure queue and health. Document backups, retention, rotation and recovery.
- Compatibility: test a pinned 0.4.0 first, follow change log before upgrades; keep public API small and stable. Publish exact compatibility matrix; no promise of support for all 0.x. Support Cargo features to avoid unused components. Record architectural decisions and migration notes.

# 7. Implementation roadmap and decision gates

No calendar deadline is assumed. Milestones are ordered by engineering risk. P0 is the next task, not a completed implementation. PostgreSQL is a first experimental engine, not a final application requirement.

| Phase | Deliverable | Exit gate |
|---|---|---|
| P0 – Feasibility and ADRs | Minimal disposable Rust spike pinned =0.4.0; existing crate comparison; source lockfile and CI fixture | Demonstrate scoped default, nested/sibling task isolation, no stale model access, before-query hook coverage; identify pre-job-decode hook gap; verify native configuration/driver features and migration API. Decide contribute/reuse vs standalone. |
| P1 – Core / control plane | Tenant IDs, repository, lifecycle, immutable scopes, resolvers, routes and policy, event/bootstrap contracts | SEC-01–05 and 09 pass in minimal app, API contract documented; no global tenant mutation. |
| P2 – DB structural / provisioning | PostgreSQL per DB; migration ledger, admin roles, lifecycle compensation, lease/pool cap; SQLite, MySQL/MariaDB adapters and schema | Real-engine destructive/credential/isolation tests; active leases never evicted, no cross-tenant named handles; reproducible migrations. |
| P3 – Shared database | Typed scopes/relations/owned writes/validation; Postgres RLS and policy tooling; other-engine checked API | SEC-06/07, raw SQL RLS under restricted role, no unclaimed automatic guarantees; documented supported configurations. |
| P4 – Cross-cutting isolation | Cache/Redis/storage/sessions/auth/job envelope/worker/scheduler/events/config logging | SEC-08–12, queue pre-decode/failure hook solved or clearly blocked, session/cookie ordering, async propagation and flush/lock/stream isolation. |
| P5 – Lifecycle breadth | Pending, maintenance, impersonation, syncing, URLs/assets, broadcasting/mail/search/feature adapters, admin commands/parallel migrations | All baseline v3 tests/feature rows implemented; v4 advanced flows and equivalent integrations verified, destructive ops gated. |
| P6 – Finish compatibility and stabilization | v4 residuals including SQL Server, third-party equivalent adapters, driver validation; docs, migration guide, benchmarks, independent review | Complete scoped parity matrix with evidence; unresolved capability must be called out and not counted. No v4 full-parity release with SQL Server missing. |
| P7 – Pilot and release | Synthetic school example, then staging migration using one chosen user application | Restore/reconcile checks, tested rollback, load/security sign-off; v1 only following supported-version and feature completeness review. |

## P0 feasibility checklist

- Pin registry artifacts and Rust toolchain, capture checksum/lock. Compile only selected framework features with an example provider.
- Source-derived spike: A/B SQLite structural fixture with markers and same local IDs, then actual PostgreSQL role boundaries. Test same-request join A/B and nested central path. Try explicit tenant A connection from tenant B and stale loaded model/handle after rotate.
- Verify public before_executing and before_starting_transaction hooks cover all relevant query paths, including model relations, streaming, migration and implicit joins; verify no secret values required for structural guard.
- Demonstrate RLS under safe roles/transaction scope and validate policy completeness; measure query overhead. Evaluate safe shared-table scope API on non-RLS engines.
- Inspect/execute job decode ordering with duplicate model IDs and central queue storage; try ID-only envelope/registered job adapter. Test failed hook, dispatch after commit, chained/batched jobs. File upstream issue proposal if public pre-restoration extension unavailable.
- Test custom cache Store full operation coverage, session start and auth/binding order, storage disk wrapper and streaming ownership. Confirm configuration overrides, URL/log/mail/search/broadcast public hooks. If no hook, prefer explicit adapter or public upstream interface.
- Compare C1 and C2 on pinned 0.4 (upgrade in disposable worktree only) against same conformance tests. Decide selective reuse or contribute based on security architecture, licensing, maintainability and remaining work. No fork/publication without reason.
- Commit ADR 001 (scope), 002 (DB enforcement), 003 (jobs), 004 (package topology and framework compatibility), 005 (upstream and license), 006 (supported engines, including SQL Server path).
- Record measured feasibility results, update statuses and produce implementation issue sequence. No production app changes.

## Risks and decisions needing review later

| Risk | Mitigation / release blocker |
|---|---|
| Framework beta API churn | Exact pin, compatibility layer and CI, upstream issues rather than undocumented internals. |
| Unsafe automatic scoping | Fail closed, native guard for connections, RLS/typed shared mode, explicit raw SQL restrictions; test memo and stale handles. |
| Missing job pre-decode hook | Envelope initially; do not advertise transparent model-bearing jobs until resolved. |
| SQL Server v4 gap | Research driver/ORM integration; if absent, publish explicit partial v4 status only. |
| Many tenants and pool explosion | Lease cap/idle eviction, per-server limits, timeout and instrumentation, measure not assume. |
| Distributed registry staleness | Generation and freshness policy, invalidation outbox; central checks on sensitive operations. |
| Existing crate license/maintenance | Confirm actual license and provenance; contribute if aligned; independent ownership only when justified. |
| Legacy data/routing mismatch | Audit user app before migration, maintain mapping, backups and rollbacks, preserve stable identifiers. |

The major decisions deferred for the user: project name, license/distribution policy after reuse investigation, application-specific isolation/engine choice, production migration schedule, and acceptance of a possible staged release if SQL Server or another upstream feature is not ready. No user input is needed for research or feasibility planning today.

# 8. Laravel PHP application migration strategy (future)

Do not rewrite an existing school production application by replacing one package at a time. First inventory actual models, migrations, tenant/domain records, config/internal attributes, bootstrapper extensions, queues, policies, file layouts, cache and scheduled jobs. Document DB driver/version, tenant IDs including types/collation, credentials, ownership, sync and custom integration behavior. Inventory data volume and cross-tenant reports.

Develop a Rust sandbox using synthetic data, not customer data. For an actual staging migration retain original tenant identifiers or explicit lossless mapping; preserve references and ownership; recreate engine constraints/indexes and migration ledger deliberately. Map authentication, password hashing formats and cookies/sessions only after compatibility and safety checks (forced sign-in may be simpler). PHP queue payloads are not Rust envelopes; drain the old queue, translate outstanding work deliberately, avoid duplicate execution, then switch producer/worker together. Verify storage checksums, permissions and domain ownership, invalidate cache safely instead of relying on shared serialized values. Migrate one tenant or a synthetic sample first and reconcile exact row counts, referential integrity, school-level reports, exam/fee totals and sample queries; test negative cross-tenant reads.

Plan staged traffic and write cutover, read-only/shadow comparison where appropriate, backup and rehearsed rollback. If dual-running is necessary, define single writer/source-of-truth and idempotent replication; do not promise cross-language DB atomicity. Monitor and be able to revert routing without losing new writes. Decide migration by actual application readiness and framework stabilization, not the release date of this research.

# Appendix A — Traceable feature parity and acceptance matrix

All rows below are required public-package or equivalent-capability targets except marked extensions (E). Baseline labels: 3 = v3 stable; 4 = v4 additional or enhanced; 3/4 = both. Every row is **Not implemented / Not runtime verified**. The phase indicates earliest suitable stage (P0 is feasibility, P1–P6 feature delivery). Source codes S1/S2 mean pinned tree/source; S3–S5 public docs. Where a feature is inferred from an inspected tree or documentation rather than file bodies, this is a specification to validate, not a source-code behavioral guarantee. The matrix establishes a complete grouped inventory of the identified public feature surface, not a claim that every individual option or test is exhaustively proven.

## A1. Tenant management and lifecycle (TEN)
| ID | Capability / baseline | Source and route | Required acceptance check |
|---|---|---|---|
| TEN-01 | Central tenant registry; 3/4 | S1/S2 Tenant model; Build P1 | Create/read/update/delete via central store; no tenant DB required. |
| TEN-02 | Custom tenant & domain model contracts; 3/4 | S1/S2 Contracts; Wrap P1 | App-defined school model resolves and lifecycle works. |
| TEN-03 | Custom ID & tenant key column; 3/4 | S1/S2 config; Build P1 | Integer/string/UUID custom IDs; canonical resource identity non-colliding. |
| TEN-04 | Generated IDs; UUID, ULID, random int/string/hex, UUIDv7; 4 | S2 generators; Build P1/P5 | Configurable types validate uniqueness; preserve external IDs. |
| TEN-05 | JSON data / virtual custom fields, internal keys; 3/4 | S1 HasDataColumn/HasInternalKeys; S2 config; Wrap P1 | Typed profile survives round trip; reserved metadata protected. |
| TEN-06 | Encrypted tenant attributes and credentials; 3/4 | S3 encryption; Wrap P2 | Encrypt at rest, redact and rotate secret; no serialization to jobs. |
| TEN-07 | Domains, ownership, primary domain and lowercasing; 3/4 | S1 Domain/PrimaryDomain/test; Build P1 | Unique normalized domain; duplicate/race conflict. |
| TEN-08 | Single-domain column records; 4 | S2 SingleDomainTenant; Build P1 | Single and many-domain strategies use same resolver contract. |
| TEN-09 | Per-tenant DB parameters/templates; 3/4 | S1/S2 config; Wrap P2 | Distinct safe database name/credential/template; reject invalid input. |
| TEN-10 | Lifecycle pipeline sync/queued, customization; 3/4 | S1 provider stub, S2 Jobs; Build P2 | Step failure stops activation, retry/compensate; customizable. |
| TEN-11 | Pre-provisioned pending pool & default attrs; 4 | S2 HasPending/tests; Build P5 | Ready resource stays unroutable pending; defaults satisfy schema. |
| TEN-12 | Concurrent atomic claim/create fallback; 4 | S2 PendingTenantsTest; Build P5 | Two claimers never get same tenant; failed claim rolls back. |
| TEN-13 | Pending filters, count/age cleanup; 4 | S2 PendingScope/commands; Build P5 | Exclusion from identification; explicit migration include/exclude. |
| TEN-14 | Maintenance state, secret/bypass and events; 3/4 | S1/S2 MaintenanceMode middleware; Build P5 | Tenant A down, B unaffected; authorized bypass only. |
| TEN-15 | Deletion policy, domain/storage/DB cleanup; 3/4 | S1/S2 Jobs; Build P2/P5 | Mark unroutable; clean only owned resources; retries idempotent. |

## A2. Identification and routing (ID)
| ID | Capability / baseline | Source and route | Required acceptance check |
|---|---|---|---|
| ID-01 | Full domain identification; 3/4 | S1/S2 resolvers; Wrap P1 | Verified host maps correct tenant; unknown host rejected. |
| ID-02 | Subdomain identification; 3/4 | S1/SubdomainTest, S2 config; Build P1 | Match configured suffix boundary; reject spoof/multi-label ambiguity. |
| ID-03 | Domain or subdomain; 3/4 | S1 combined test; Build P1 | Both schemes use deterministic shared policy. |
| ID-04 | Path parameter; 3/4 | S1/S2 PathTenantResolver; Wrap P1 | Path parameter stripped/retained as configured, invalid ID fails. |
| ID-05 | Request header and query; 3/4 | S1 request-data source; Wrap P1 | Configurable names; conflicting/supplied invalid values fail. |
| ID-06 | Cookie-based identity; 4 | S2 request-data source; Wrap P1/P4 | Verified cookie and auth, no bypass or fixation. |
| ID-07 | Origin header identity; 4 | S2 Origin middleware; Wrap P1 | Treat as candidate only, allowlist/membership independently. |
| ID-08 | Alternate whitelisted tenant lookup column / eager relationships; 4 | S2 config, Tenancy.find; Build P1 | Slug/ID resolve only allowed columns; no injection. |
| ID-09 | Cached lookup, TTL, store, invalidation; 3/4 | S1 CachedTenantResolver; Build P1/P4 | Update/delete and multi-node cache invalidation; no stale access. |
| ID-10 | Custom resolver and failure handler; 3/4 | S1/S2 contracts; Build P1 | App can resolve external account; explicit error or valid public central route. |
| ID-11 | Prevent central host tenant routes and reverse; 3/4 | S1/S2 access middleware; Wrap P1 | Central and tenant route policies independent, correct denial. |
| ID-12 | Universal routes; 3/4 | S1 Features, S2 RouteMode; Wrap P1 | Same handler both contexts only when declared; invalid ID never central fallback. |
| ID-13 | Early identification and middleware ordering; 3/4 | S3 early ID, S2 EarlyIdentificationTest; Gate P0/P1 | Binding/auth/validation/session and service resolution occur in correct scope. |
| ID-14 | Tenant route cloning / prefixes; 4 | S2 CloneRoutesAsTenant; Equivalent P5 | Central base route plus path-scoped equivalent with separate names. |
| ID-15 | Configurable routing mode/failure and tenant parameter; 4 | S2 config/route source tree; Wrap P1/P5 | Domain/path/universal mode policies and safe parameter whitelist. |

## A3. Context, events and extension (CTX)
| ID | Capability / baseline | Source and route | Required acceptance check |
|---|---|---|---|
| CTX-01 | Automatic mode; 3/4 | S1 AutomaticModeTest; Native+Wrap P1 | Normal tenant handler resources operate in correct scope. |
| CTX-02 | Manual mode / explicit resource selection; 3/4 | S3 manual mode; Build P1 | Manually scoped tenant/central operation returns expected result. |
| CTX-03 | Initialize by tenant/id, current/current-or-fail, reinitialize; 3/4 | S1/S2 Tenancy; Build P1 | Invalid ID fails, refresh same tenant, no-op rules documented. |
| CTX-04 | End, run, central, nested scope restore; 3/4 | S1/S2 Tenancy, TenantRun; Build P1 | Return result, restore after success/error/cancel/panic; intentional safe deviation. |
| CTX-05 | Run for multiple tenants, custom filter; 3/4 | S1/S2 Tenancy; Build P1/P5 | Iterate selected or all, deterministic fail policy, independent scope. |
| CTX-06 | Custom bootstrapper and selection per tenant; 3/4 | S1/S2 contract/config; Build P1 | Register user extension, dependency order, only selected boots. |
| CTX-07 | Partial failure and reverse completed bootstrappers; 4/hardening | S2 InitializedBootstrappersTest; Build P1 | A succeeds, B fails, A released once; no leaked scope. |
| CTX-08 | App features register once; 3/4 | S1/S2 Feature contracts; Wrap P1 | Custom feature installed only once; enable/disable via typed config. |
| CTX-09 | Tenant/domain lifecycle events; 3/4 | S1/S2 Events; Wrap P1/P2 | Create/save/update/delete pre/post event, correct payload and postcommit contract. |
| CTX-10 | Tenancy lifecycle/bootstrap/revert events; 3/4 | S1/S2 event classes and listeners; Build P1 | Event phase order stable; log failure and revert accurately. |
| CTX-11 | DB create/migrate/seed/rollback/delete events; 3/4 | S1/S2 Events; Wrap P2 | Every successful stage emits matching event once; accurate failures. |
| CTX-12 | Pending, maintenance, storage/symlink events; 4 | S2 Events tree; Wrap P5 | Claim/maintenance/storage phases publish correct outcomes. |
| CTX-13 | Async task propagation and same-context sibling isolation; E | L4/L5; Build P0/P1 | join! A/B and cancellation never cross IDs; wrapper spawn and stream safe. |

## A4. Database provisioning, scoping and operations (DB)
| ID | Capability / baseline | Source and route | Required acceptance check |
|---|---|---|---|
| DB-01 | Native separate DB/automatic selection; 3/4 | S1 DB manager, L5; Native+Wrap P2 | Ordinary native queries and records reach correct DB. |
| DB-02 | Explicit central and tenant connection/model; 3/4 | S1 CentralConnection/TenantConnection; Wrap P2 | Explicit authorised central registry stays central in tenant scope. |
| DB-03 | MySQL DB provision/delete; 3/4 | S1/S2 managers; Wrap P2 | Create migrate seed delete A without touching B. |
| DB-04 | MariaDB dialect; 3/4 | S1 config, L5; Wrap P2 | Actual MariaDB CI; correct DDL and schema. |
| DB-05 | PostgreSQL DB provision/delete; 3/4 | S1/S2 managers; Wrap P2 | Separate database per A/B and constrained access. |
| DB-06 | PostgreSQL schema manager; 3/4 | S1/S2 managers; Wrap P2 | Same server, separate schema; cross-schema query blocked. |
| DB-07 | SQLite file DB and independent memory DB; 3/4 | S1/S2 managers; Wrap P2 | Per-tenant file/memory isolation, no shared-cache collision. |
| DB-08 | SQLite WAL/SHM cleanup, ATTACH restriction; 4 | S2 jobs/DisallowSqliteAttach; Gate P2/P6 | Explicit owned files removed; unauthorized attach fails. |
| DB-09 | DB name prefix/suffix, custom template settings and host; 3/4 | S1/S2 config; Build P2 | Safe generated identifier, read/write endpoint config, reject collision. |
| DB-10 | Admin permission-controlled DB users; 3/4 | S1 MySQL permission-controlled; S2 Pg/schema; Wrap P2 | Tenant credentials can't access another DB; partial create compensates. |
| DB-11 | SQL Server regular & permission-controlled; 4 | S2 managers, S5, L5; Gate P6 | Native or equivalent queries/migration + isolated users succeed on SQL Server. |
| DB-12 | Custom database manager / provisioning contract; 3/4 | S1/S2 contracts; Build P2 | Custom manager implements capabilities; unsupported use fails boot. |
| DB-13 | Harden connection parameters and credentials; 4 | S2 ValidatesDatabaseParameters; L5; Build P2 | Malformed URL/identifiers rejected, rotation generation active. |
| DB-14 | Single-database tenant row scope for primary model; 3/4 | S1 TenantScope/test; Gate P0/P3 | Owned rows visible only in authorized tenant, central explicitly allowed. |
| DB-15 | Parent/secondary and relationship scope; 3/4 | S1 ParentModelScope/test; Build P3 | Direct child and eager/join access cannot expose B. |
| DB-16 | Fill current tenant on create; custom column; 3/4 | S1 BelongsToTenant; S2 FillsCurrentTenant; Wrap P3 | Insert fills expected ID; prevent resource transfer without admin. |
| DB-17 | Explicit without-tenancy/global model; 3/4 | S1 single DB test; Build P3 | Only declared global models or central permission unscoped. |
| DB-18 | Tenant unique/exists validation; 3/4 | S1 HasScopedValidationRules; Wrap P3 | A and B same name allowed; B's IDs not valid in A. |
| DB-19 | PostgreSQL RLS role & per-tenant settings; 4 | S2 RLS bootstrapper; PG1; Gate P0/P3 | Non-owner role denies absent/wrong tenant on raw CRUD. |
| DB-20 | RLS table/trait policy generation and fixtures; 4 | S2 RLS/PolicyManagers; Build P3 | Derive correct owner path and permissions; reject recursive/unrelated table. |
| DB-21 | Native before-query/transaction enforcement & stale leases; E | L5/L6; Gate P0/P2 | Reject unauthorized explicit connection, stale handle, cross-scope transactions. |
| DB-22 | Bounded connection pools, eviction and generation; E | L5; C1 tests; Build P2 | Hold leases during use; global cap and eviction idle only. |
| DB-23 | Hybrid DB strategy per tenant; E | C2; Build P6 | Registry routing picks strategy; same ownership guarantees. |
| DB-24 | Central/tenant tagged migration history; 3/4 | S1/S2 Migrate; L5; Wrap P2 | Independent version ledger, correct connection and lock. |
| DB-25 | Migrate selected/all, custom migrations/options; 3/4 | S1/S2 Commands; Wrap P2 | Tenant filter and configurable migration paths/options applied. |
| DB-26 | Seed custom seeders/options; 3/4 | S1/S2 Seed/Jobs; Wrap P2 | Per-tenant seed idempotency and correct context. |
| DB-27 | Rollback and fresh tenant migrations; 3/4 | S1/S2 Commands; Wrap P2/P5 | Correct data/schema targets; destructive confirmation. |
| DB-28 | Parallel migrate/rollback/fresh, skip failures; 4 | S2 ParallelCommand, S5; Build P5 | Bounded parallelism, summary/resume after one tenant fails. |
| DB-29 | Tenant schema dump & prune; 4 | S2 TenantDump, L5 schema_dump; Wrap P5 | Load compatible dump; prevent prune on incomplete tenants. |
| DB-30 | Central migrate:fresh override, optional drop tenants; 4 | S2 MigrateFreshOverride; Build P5 | Default central op preserves tenants; explicit dry-run drop only. |

## A5. Resource bootstrapping and authentication (RES)
| ID | Capability / baseline | Source and route | Required acceptance check |
|---|---|---|---|
| RES-01 | Cache separation via tags and global cache; 3/4 | S1 CacheBootstrapper/GlobalCache; L7 Store; Wrap P4 | Same keys differ; explicit global read/write; clear only A. |
| RES-02 | Cache prefix across supported drivers; 4 | S2 CacheTenancy/CacheTags, L7; Wrap P4 | Memory, Redis, database cache, configurable stores; atomic ops scoped. |
| RES-03 | DB cache/session store separation; 4 | S2 DatabaseCacheBootstrapper/DatabaseSession; Wrap P4 | Central infrastructure pin or tenant-specific store as policy; no new shared state. |
| RES-04 | Redis prefix for selected connections; 3/4 | S1/S2 config/Redis bootstrapper; Wrap P4 | Prefix all supported key/multi/script/lock actions; central queue unaffected. |
| RES-05 | File storage root, suffix, per-disk override; 3/4 | S1/S2 FilesystemBootstrapper; Wrap P4 | Read/write/list/copy/delete and stream isolated; safe root. |
| RES-06 | Asset helper and tenant asset route; 3/4 | S1 TenantAssetsController, S2 TenantAssetController; Equivalent P5 | Serve allowed assets only; customizable route/header middleware. |
| RES-07 | Tenant storage URL/URL override & temporary URLs; 4 | S2 config, S5; Wrap P4/P5 | Signed URL correct tenant/expiration and root; no other tenant objects. |
| RES-08 | Per-tenant storage create/delete/link/unlink; 4 | S2 Actions/Jobs/Commands; Build P5 | No path collisions, unsafe symlinks rejected, only owned directory removed. |
| RES-09 | Session stamp and scope middleware; 3/4 | S1 ScopeSessionsTest; Wrap P4 | A session cannot be reused in B; bind before auth. |
| RES-10 | Driver-specific session/cache scoping; 4 | S2 DatabaseSessionBootstrapper/config; Gate P0/P4 | DB/Redis/file/cookie driver tested or explicit unsupported policy. |
| RES-11 | Tenant-local users/auth policy and central sharing; 3/4 | S3 session scoping/integrations; Wrap P4 | Resolve before auth; validate membership/issuer, tenant guards; no ID collision. |
| RES-12 | Tenant config mapping and typed override; 3/4 | S1 TenantConfig, S2 TenantConfigBootstrapper; Wrap P4 | Different locale/timezone/profile within parallel scopes, global immutable. |
| RES-13 | Scoped mail config/credentials; 4 | S2 MailConfigBootstrapper; Gate P4/P5 | Two tenants use correct from/transport in HTTP/jobs; no credential leak. |
| RES-14 | Tenant URL generator including path IDs, signed URLs; 4 | S2 UrlGeneratorBootstrapper/S5; Wrap P5 | Correct URL host/path; signed route can't be replayed for wrong tenant. |
| RES-15 | Root/base URL in CLI/background mail; 4 | S2 RootUrlBootstrapper; Wrap P5 | Generate tenant URL outside HTTP with trusted registered domain. |
| RES-16 | Broadcasting configuration / tenant-specific keys; 4 | S2 BroadcastConfig; Gate P5 | Private credentials per tenant or explicit configured shared transport. |
| RES-17 | Broadcasting channel prefix & subscription authorization; 4 | S2 BroadcastChannelPrefix; Wrap P5 | A cannot subscribe/publish to B, presence identity scoped. |
| RES-18 | Log channels / tags; 3/4 | S1 TelescopeTags, S2 LogChannel; Equivalent P4/P5 | Tenant-correct structured trace/errors, redacted data, no sibling contamination. |
| RES-19 | Search index/prefix; 4 | S2 ScoutPrefixBootstrapper; Equivalent P5 | Tenant docs/index and delete/update operations safely scoped. |
| RES-20 | Vite shared/tenant assets; 3/4 | S1/S2 ViteBundler; Equivalent P5 | Use central bundle when appropriate, configure tenant asset URL safely. |
| RES-21 | Cache locks, rate limits, memos and feature flags; E | L7/framework manifest; Wrap P4/P5 | Same feature key/lock/rate key A/B cannot interfere, explicit global mode. |

## A6. Queues, console and testing (OPS)
| ID | Capability / baseline | Source and route | Required acceptance check |
|---|---|---|---|
| OPS-01 | Queue tenant identification fixed at dispatch; 3/4 | S1 QueueTest, L6 Payload; Wrap P4 | Worker receives A even after caller switches to B. |
| OPS-02 | Central queue connection and jobs; 3/4 | S1 QueueTenancyBootstrapper; Wrap P4 | Central job has explicit central identity; no stale tenant from previous job. |
| OPS-03 | Worker initializes tenant, retry/failure/requeue, restore; 3/4 | S1 QueueTest, L6; Gate P0/P4 | Success, failure, retry and worker recycle all isolate correctly. |
| OPS-04 | Persistent queue handling and bootstrap options; 4 | S2 PersistentQueueTenancyBootstrapper; Wrap P4/P5 | Long-lived workers switch scopes with no leakage. |
| OPS-05 | Job model restoration in right tenant; 3/4 | S1 QueueTest, L6 job.rs; Gate P0/P4 | Same model ID A/B decoded only after auth scope; safe failed hook. |
| OPS-06 | Queued listener and lifecycle pipelines; 3/4 | S1 QueueableListener, S2 Jobs; Wrap P4/P5 | Committed event dispatch/retry idempotent; context intact. |
| OPS-07 | Batches, chains, locks, failed hooks and callback context; 4/E | L6; S5 queue changes; Gate P4/P5 | Native queue operations never fall back to tenant transport unexpectedly. |
| OPS-08 | Tenant-aware scheduled/workflow jobs; E | L1 schedule/workflow manifest; Wrap P5 | Bounded tenant work, stale tenant rejected, workflow resumable. |
| OPS-09 | Installation, config and central migrations; 3/4 | S1/S2 Install; L3; Equivalent P1 | Provider installs schema and commands; Rust Cargo ergonomics; version upgrade. |
| OPS-10 | Tenant list and filtering command; 3/4 | S1 TenantList, S2 config; Wrap P1/P5 | Filter IDs/pending/state, no exposed secrets. |
| OPS-11 | Tenant-aware arbitrary commands and arguments/options; 3/4 | S1/S2 Concerns & Run; Wrap P5 | Scoped output, failure codes and interactive input where supported. |
| OPS-12 | Interactive tenant shell (tinker equivalent); 4 | S2 Tinker; Equivalent P5/P6 | Authorized scoped inspection/commands, no unsafe arbitrary central access. |
| OPS-13 | Maintenance, pending, symlink, token purge and RLS CLI; 4 | S2 Commands tree; Wrap P5 | Commands respect filters, privilege & dry-run destructive actions. |
| OPS-14 | Central and tenant command/migration selection; 3/4 | S1/S2 Concerns; Wrap P2/P5 | Explicit nonempty target filter, correct exit summary. |
| OPS-15 | Test helpers, testing reset and isolation; 3/4 | S3 testing, S1/S2 tests, L3; Build P1–P6 | Independent DB names, fixture tenant scope, cleanup even on failures. |
| OPS-16 | Runtime cleanup and safety validation; E | L4/L6; Build P1–P6 | Canceled request/job releases lease; unsafe boot settings rejected, audit. |

## A7. Sync, optional features and integration equivalents (FEAT)
| ID | Capability / baseline | Source and route | Required acceptance check |
|---|---|---|---|
| FEAT-01 | Resource syncing with stable global ID and tenant map; 3/4 | S1 ResourceSyncingTest; Build P5 | Selected global user replicated to authorized A/B; unrelated tenants untouched. |
| FEAT-02 | Central-to-tenant and tenant-to-central propagation; 3/4 | S1 UpdateSyncedResource, S2 resource syncing; Build P5 | Changed allowed attributes propagate correct destinations, no loops. |
| FEAT-03 | Separate creation vs update attribute set; 4 | S2 ResourceSyncing modules, S5; Build P5 | Only designated fields update; new record has configured creation attrs. |
| FEAT-04 | Attach/detach both directions, mapping and pivot events; 4 | S2 ResourceSyncing listeners; Build P5 | Membership changes create/remove appropriate mapping/resource. |
| FEAT-05 | Master/resource deletion, soft/force, restore; 4 | S2 sync classes/events; Build P5 | Top-down delete/restore correct rows, remove mappings, retry safe. |
| FEAT-06 | Polymorphic syncing, custom pivots and queued listeners; 3/4 | S1 tests/S2 TenantMorphPivot; Build P5 | Multiple model types and global IDs map separately. |
| FEAT-07 | Sync event payload for local vs foreign records; 3/4 | S1/S2 event source tree; Wrap P5 | No recursion, audit and reconcile failed destination. |
| FEAT-08 | User impersonation tokens; 3/4 | S1 UserImpersonation, S2 Token model; Build P5 | Authorized admin enters intended tenant, token expires and is single use. |
| FEAT-09 | Impersonation session state and purge; 4 | S2 command/S5; Build P5 | Audit original actor; session validated; expired/replayed token rejected. |
| FEAT-10 | Cross-domain redirects; 3/4 | S1/S2 Feature; Wrap P5 | Preserve allowed relative path and query, never open redirect. |
| FEAT-11 | Tenant maintenance/bypass; 3/4 | S1/S2 maintenance; Build P5 | Non-admin receives configured response; B remains healthy. |
| FEAT-12 | Tenant attribute encryption; 3/4 | S3 encryption; Wrap P2/P5 | Use scoped encrypted storage and controlled key rotation. |
| FEAT-13 | Telescope tagging / Horizon-like monitoring; 3/4 | S3/S4 integration; Equivalent P5/P6 | Tenant-aware tracing/job monitoring and policy filtering, not PHP package clone. |
| FEAT-14 | Fortify/Jetstream/Sanctum/Passport auth equivalents; 3/4 | S3/S4 integrations; Equivalent P5/P6 | Native auth, guards/session and token issuer/audience isolate tenant. |
| FEAT-15 | Spatie-like permissions/media integrations; 3/4 | S3/S4 integrations; Equivalent P6 | Tenant-scoped roles and media adapter; no shared authorization cache. |
| FEAT-16 | Livewire/Inertia/Vite tenant routing; 3/4 | S3/S4 integrations; Equivalent P5/P6 | Laravel Rust Inertia/Vite route/assets/CSRF behavior; analogous dynamic requests. |
| FEAT-17 | Nova/Orchid/Filament-like admin integration; 3/4 | S3/S4 public integrations; Equivalent P6 | Central admin and tenant admin route/data boundaries; plugin extension examples. |
| FEAT-18 | Sail/deployment integration equivalent; 3/4 | S3/S4 integrations; Equivalent P6 | Multi-service local dev, DB/Redis config and production deployment guide. |
| FEAT-19 | Real-time facades / PHP helper ergonomics; 3/4 | S3 real-time facades; Equivalent P6 | Rust public facade/traits provide same capability without PHP facade mimic. |
| FEAT-20 | Documentation for app-specific shared auth/billing/custom DNS & HTTPS; A | S3/S4 integration use cases; Equivalent P6 | Document adapter contracts; do not claim paid tutorial/product implementation. |

### Matrix interpretation

130 rows (including proposed enhancements and functional integration equivalents) cover the discovered domains. A few requirements intentionally overlap e.g. lifecycle vs CLI and authorization vs session; each check validates a different layer. Exact counts and labels are mechanically checked when generating the file. This is the initial engineering contract for all identified feature areas. Parity sign-off requires mapping the remaining upstream configuration detail and test cases to these IDs or adding new rows and versioning the baseline. A gap cannot be relabeled as parity without evidence.

# Appendix B — Primary sources and audit manifest

Research date: 16 December 2026. Public source and release references:

- **S1:** [Stancl v3.10.1 release](https://github.com/archtechx/tenancy/releases/tag/v3.10.1), [pinned v3 tree](https://github.com/archtechx/tenancy/tree/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526).
- **S2:** [Pinned v4 master tree](https://github.com/archtechx/tenancy/tree/0b3ab816a0d32783e4a59768b637ceb4a19863fd) (development, not release).
- **S3:** [v3 guide and section index](https://tenancyforlaravel.com/docs/v3/introduction/); [bootstrappers](https://tenancyforlaravel.com/docs/v3/tenancy-bootstrappers/); [single DB](https://tenancyforlaravel.com/docs/v3/single-database-tenancy/); [tenant identification](https://tenancyforlaravel.com/docs/v3/tenant-identification/); [synced resources](https://tenancyforlaravel.com/docs/v3/synced-resources-between-tenants/); [queues](https://tenancyforlaravel.com/docs/v3/queues/).
- **S4:** [v4 official documentation](https://v4.tenancyforlaravel.com/introduction/).
- **S5:** [v4 what's new](https://v4.tenancyforlaravel.com/version-4/), [changelog](https://v4.tenancyforlaravel.com/changelog/), [upgrade guide](https://v4.tenancyforlaravel.com/upgrading/). Public v4 docs may lag source.
- **L1:** [Laravel Rust release metadata](https://docs.rs/crate/laravel-rust/0.4.0), [official beta announcement](https://laravel.com/blog/introducing-laravel-for-rust/), [installation](https://laravel.com/rust/docs/installation).
- **L2:** [Laravel Rust v0.4.0 source tree](https://github.com/laravel/rust-framework/tree/4271251a0a4839c8698088f9e2f2137289a86450), [tagged manifest](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/Cargo.toml), [upgrade guide](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/docs/upgrade.md).
- **L3:** [Package development](https://laravel.com/rust/docs/packages), [documentation index](https://laravel.com/rust/docs).
- **L4:** [Context](https://laravel.com/rust/docs/context), [tagged core context](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/context/mod.rs).
- **L5:** [Database guide](https://laravel.com/rust/docs/database), [database manager](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db.rs), [query guard](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/diagnostics.rs).
- **L6:** [Queue restoration ordering](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/queue/src/queue/job.rs#L404-L422), [payload context](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/queue/src/queue/payload.rs).
- **L7:** [Cache Store contract](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/cache/src/cache/store.rs), [provider](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/foundation/provider.rs).
- **C1:** [laravel-tenancy-rs 0.5.0 metadata/README](https://docs.rs/crate/laravel-tenancy-rs/0.5.0); [source tree](https://github.com/jfatr/laravel-tenancy-rs/tree/9fc262e8a46f334be70fcb1302897fb3a3663aa5); [concurrency warning](https://github.com/jfatr/laravel-tenancy-rs/blob/9fc262e8a46f334be70fcb1302897fb3a3663aa5/src/tenancy.rs#L917-L918).
- **C2:** [laravel-tenantry 0.8.1 metadata/README](https://docs.rs/crate/laravel-tenantry/0.8.1); [source](https://github.com/redhaven-rs/laravel-tenantry/tree/1c3e8d81f30d0205f0a7a1b1f876dd210d386f4e).
- **C3:** [laravel-tenants 0.3.0 metadata/README](https://docs.rs/crate/laravel-tenants/0.3.0); [inspected main source](https://github.com/mateffy/laravel-rust-tenants/tree/55bdc74eb5245f8f037707478a6680fbe7d47efe).
- **C4:** [laravel-tenanted 0.6.0 metadata/README](https://docs.rs/crate/laravel-tenanted/0.6.0); [source](https://github.com/cole-robertson/laravel-tenanted/tree/abd2aac6e4b4de22f1aff14d2ca75fa95ed0885b).
- **C5:** [laravel-rust-multitenancy 0.1.0 metadata/README](https://docs.rs/crate/laravel-rust-multitenancy/0.1.0); [source](https://github.com/yousefkadah/laravel-rust-multitenancy/tree/c23e35d521331d17dda03cdd5de335f908f1302c).
- **PG1:** [PostgreSQL official row-security policies](https://www.postgresql.org/docs/current/ddl-rowsecurity.html).
- **T1:** [Tokio task spawn documentation](https://docs.rs/tokio/latest/tokio/task/fn.spawn.html).

## Source file manifest

Each link points to the actual retrieved file in its pinned Git revision. File retrieval is evidence of static access; it does not imply an exhaustive line-by-line review or test execution. A few earlier main-branch source reads were intentionally superseded by version-pinned release reads and not counted.

### S1 — Stancl v3.10.1 (23 files)

- [assets/config.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/assets/config.php) — 201 lines retrieved.
- [assets/TenancyServiceProvider.stub.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/assets/TenancyServiceProvider.stub.php) — 149 lines retrieved.
- [src/Tenancy.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Tenancy.php) — 170 lines retrieved.
- [src/TenancyServiceProvider.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/TenancyServiceProvider.php) — 131 lines retrieved.
- [src/Listeners/BootstrapTenancy.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Listeners/BootstrapTenancy.php) — 24 lines retrieved.
- [src/Listeners/RevertToCentralContext.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Listeners/RevertToCentralContext.php) — 24 lines retrieved.
- [src/Database/DatabaseManager.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Database/DatabaseManager.php) — 106 lines retrieved.
- [src/Database/Concerns/TenantRun.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Database/Concerns/TenantRun.php) — 35 lines retrieved.
- [src/Bootstrappers/QueueTenancyBootstrapper.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Bootstrappers/QueueTenancyBootstrapper.php) — 161 lines retrieved.
- [src/Database/TenantScope.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Database/TenantScope.php) — 30 lines retrieved.
- [src/Database/ParentModelScope.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Database/ParentModelScope.php) — 29 lines retrieved.
- [src/Database/Concerns/BelongsToTenant.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Database/Concerns/BelongsToTenant.php) — 36 lines retrieved.
- [src/Resolvers/Contracts/CachedTenantResolver.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Resolvers/Contracts/CachedTenantResolver.php) — 81 lines retrieved.
- [src/Middleware/InitializeTenancyByRequestData.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Middleware/InitializeTenancyByRequestData.php) — 64 lines retrieved.
- [src/Middleware/ScopeSessions.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Middleware/ScopeSessions.php) — 32 lines retrieved.
- [src/Features/UserImpersonation.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Features/UserImpersonation.php) — 59 lines retrieved.
- [src/Listeners/UpdateSyncedResource.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Listeners/UpdateSyncedResource.php) — 124 lines retrieved.
- [tests/AutomaticModeTest.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/tests/AutomaticModeTest.php) — 137 lines retrieved.
- [tests/QueueTest.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/tests/QueueTest.php) — 288 lines retrieved.
- [tests/SingleDatabaseTenancyTest.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/tests/SingleDatabaseTenancyTest.php) — 374 lines retrieved.
- [tests/ScopeSessionsTest.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/tests/ScopeSessionsTest.php) — 83 lines retrieved.
- [tests/ResourceSyncingTest.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/tests/ResourceSyncingTest.php) — 664 lines retrieved.
- [tests/BootstrapperTest.php](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/tests/BootstrapperTest.php) — 225 lines retrieved.

### S2 — Stancl v4 snapshot (11 files)

- [assets/config.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/assets/config.php) — 500 lines retrieved.
- [src/Tenancy.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Tenancy.php) — 397 lines retrieved.
- [src/Database/Concerns/TenantRun.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Database/Concerns/TenantRun.php) — 30 lines retrieved.
- [src/Bootstrappers/PostgresRLSBootstrapper.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Bootstrappers/PostgresRLSBootstrapper.php) — 113 lines retrieved.
- [src/Bootstrappers/PersistentQueueTenancyBootstrapper.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Bootstrappers/PersistentQueueTenancyBootstrapper.php) — 147 lines retrieved.
- [src/Database/Concerns/HasPending.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Database/Concerns/HasPending.php) — 151 lines retrieved.
- [src/Concerns/ParallelCommand.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Concerns/ParallelCommand.php) — 215 lines retrieved.
- [src/Middleware/InitializeTenancyByRequestData.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Middleware/InitializeTenancyByRequestData.php) — 117 lines retrieved.
- [tests/RLS/PolicyTest.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/tests/RLS/PolicyTest.php) — 747 lines retrieved.
- [tests/PendingTenantsTest.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/tests/PendingTenantsTest.php) — 511 lines retrieved.
- [tests/InitializedBootstrappersTest.php](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/tests/InitializedBootstrappersTest.php) — 88 lines retrieved.

### L2 — Laravel Rust v0.4.0 (41 files)

- [Cargo.toml](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/Cargo.toml) — 385 lines retrieved.
- [docs/upgrade.md](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/docs/upgrade.md) — 317 lines retrieved.
- [docs/upgrading.md](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/docs/upgrading.md) — 53 lines retrieved.
- [src/context.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/context.rs) — 29 lines retrieved.
- [crates/core/src/context/mod.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/context/mod.rs) — 972 lines retrieved.
- [crates/core/src/context/locals.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/context/locals.rs) — 22 lines retrieved.
- [crates/core/src/context/values.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/context/values.rs) — 245 lines retrieved.
- [crates/core/src/db/defaults.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/db/defaults.rs) — 53 lines retrieved.
- [crates/core/src/task.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/task.rs) — 361 lines retrieved.
- [crates/database/src/db.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db.rs) — 665 lines retrieved.
- [crates/database/src/db/pools.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/pools.rs) — 1228 lines retrieved.
- [crates/database/src/db/connection.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/connection.rs) — 366 lines retrieved.
- [crates/database/src/model/query.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/model/query.rs) — 751 lines retrieved.
- [crates/database/src/db/builder/model.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/builder/model.rs) — 290 lines retrieved.
- [crates/queue/src/queue/payload.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/queue/src/queue/payload.rs) — 439 lines retrieved.
- [crates/queue/src/queue/worker.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/queue/src/queue/worker.rs) — 573 lines retrieved.
- [crates/queue/src/queue/middleware.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/queue/src/queue/middleware.rs) — 195 lines retrieved.
- [crates/queue/src/queue/models.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/queue/src/queue/models.rs) — 222 lines retrieved.
- [crates/cache/src/cache/store.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/cache/src/cache/store.rs) — 555 lines retrieved.
- [src/storage.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/storage.rs) — 90 lines retrieved.
- [src/session/mod.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/session/mod.rs) — 55 lines retrieved.
- [src/foundation/provider.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/foundation/provider.rs) — 614 lines retrieved.
- [tests/database_management.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/tests/database_management.rs) — 316 lines retrieved.
- [tests/context_values.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/tests/context_values.rs) — 483 lines retrieved.
- [tests/queue_models.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/tests/queue_models.rs) — 912 lines retrieved.
- [tests/queue_middleware.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/tests/queue_middleware.rs) — 339 lines retrieved.
- [crates/queue/src/queue/job.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/queue/src/queue/job.rs) — 518 lines retrieved.
- [crates/queue/src/queue/dispatch.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/queue/src/queue/dispatch.rs) — 350 lines retrieved.
- [crates/core/src/config/database.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/config/database.rs) — 1285 lines retrieved.
- [crates/cache/src/cache.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/cache/src/cache.rs) — 573 lines retrieved.
- [crates/core/src/config/cache.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/config/cache.rs) — 528 lines retrieved.
- [crates/core/src/context/finish.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/context/finish.rs) — 544 lines retrieved.
- [tests/queue_worker.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/tests/queue_worker.rs) — 1564 lines retrieved.
- [tests/cache_extensions.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/tests/cache_extensions.rs) — 575 lines retrieved.
- [macros/queue/src/job.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/macros/queue/src/job.rs) — 445 lines retrieved.
- [crates/database/src/db/diagnostics.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/diagnostics.rs) — 270 lines retrieved.
- [crates/http/src/session/middleware.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/http/src/session/middleware.rs) — 370 lines retrieved.
- [crates/core/src/container/bindings.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/container/bindings.rs) — 127 lines retrieved.
- [crates/database/src/db/migrations.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/migrations.rs) — 329 lines retrieved.
- [crates/database/src/db/migrations/schema_dump.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/migrations/schema_dump.rs) — 801 lines retrieved.
- [crates/database/src/db/builder/execute.rs](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/builder/execute.rs) — 1554 lines retrieved.

### C1 — laravel-tenancy-rs v0.5.0 (9 files)

- [Cargo.toml](https://github.com/jfatr/laravel-tenancy-rs/blob/9fc262e8a46f334be70fcb1302897fb3a3663aa5/Cargo.toml) — 68 lines retrieved.
- [src/tenancy.rs](https://github.com/jfatr/laravel-tenancy-rs/blob/9fc262e8a46f334be70fcb1302897fb3a3663aa5/src/tenancy.rs) — 1149 lines retrieved.
- [src/queue.rs](https://github.com/jfatr/laravel-tenancy-rs/blob/9fc262e8a46f334be70fcb1302897fb3a3663aa5/src/queue.rs) — 82 lines retrieved.
- [src/scope.rs](https://github.com/jfatr/laravel-tenancy-rs/blob/9fc262e8a46f334be70fcb1302897fb3a3663aa5/src/scope.rs) — 227 lines retrieved.
- [src/database/connections.rs](https://github.com/jfatr/laravel-tenancy-rs/blob/9fc262e8a46f334be70fcb1302897fb3a3663aa5/src/database/connections.rs) — 355 lines retrieved.
- [tests/run_restore.rs](https://github.com/jfatr/laravel-tenancy-rs/blob/9fc262e8a46f334be70fcb1302897fb3a3663aa5/tests/run_restore.rs) — 258 lines retrieved.
- [tests/connection_cap.rs](https://github.com/jfatr/laravel-tenancy-rs/blob/9fc262e8a46f334be70fcb1302897fb3a3663aa5/tests/connection_cap.rs) — 323 lines retrieved.
- [tests/postgres.rs](https://github.com/jfatr/laravel-tenancy-rs/blob/9fc262e8a46f334be70fcb1302897fb3a3663aa5/tests/postgres.rs) — 226 lines retrieved.
- [tests/tenancy.rs](https://github.com/jfatr/laravel-tenancy-rs/blob/9fc262e8a46f334be70fcb1302897fb3a3663aa5/tests/tenancy.rs) — 664 lines retrieved.

### C2 — laravel-tenantry v0.8.1 (6 files)

- [Cargo.toml](https://github.com/redhaven-rs/laravel-tenantry/blob/1c3e8d81f30d0205f0a7a1b1f876dd210d386f4e/Cargo.toml) — 93 lines retrieved.
- [src/tenant.rs](https://github.com/redhaven-rs/laravel-tenantry/blob/1c3e8d81f30d0205f0a7a1b1f876dd210d386f4e/src/tenant.rs) — 623 lines retrieved.
- [src/guard.rs](https://github.com/redhaven-rs/laravel-tenantry/blob/1c3e8d81f30d0205f0a7a1b1f876dd210d386f4e/src/guard.rs) — 239 lines retrieved.
- [crates/guard/src/lib.rs](https://github.com/redhaven-rs/laravel-tenantry/blob/1c3e8d81f30d0205f0a7a1b1f876dd210d386f4e/crates/guard/src/lib.rs) — 2807 lines retrieved.
- [tests/guard.rs](https://github.com/redhaven-rs/laravel-tenantry/blob/1c3e8d81f30d0205f0a7a1b1f876dd210d386f4e/tests/guard.rs) — 1230 lines retrieved.
- [tests/architecture.rs](https://github.com/redhaven-rs/laravel-tenantry/blob/1c3e8d81f30d0205f0a7a1b1f876dd210d386f4e/tests/architecture.rs) — 1622 lines retrieved.

### C3 — laravel-tenants main (0.3.0 manifest) (5 files)

- [Cargo.toml](https://github.com/mateffy/laravel-rust-tenants/blob/55bdc74eb5245f8f037707478a6680fbe7d47efe/Cargo.toml) — 83 lines retrieved.
- [src/context.rs](https://github.com/mateffy/laravel-rust-tenants/blob/55bdc74eb5245f8f037707478a6680fbe7d47efe/src/context.rs) — 148 lines retrieved.
- [src/pools.rs](https://github.com/mateffy/laravel-rust-tenants/blob/55bdc74eb5245f8f037707478a6680fbe7d47efe/src/pools.rs) — 109 lines retrieved.
- [tests/threads.rs](https://github.com/mateffy/laravel-rust-tenants/blob/55bdc74eb5245f8f037707478a6680fbe7d47efe/tests/threads.rs) — 195 lines retrieved.
- [tests/isolation.rs](https://github.com/mateffy/laravel-rust-tenants/blob/55bdc74eb5245f8f037707478a6680fbe7d47efe/tests/isolation.rs) — 279 lines retrieved.

### C4 — laravel-tenanted v0.6.0 (4 files)

- [Cargo.toml](https://github.com/cole-robertson/laravel-tenanted/blob/abd2aac6e4b4de22f1aff14d2ca75fa95ed0885b/Cargo.toml) — 35 lines retrieved.
- [src/manager.rs](https://github.com/cole-robertson/laravel-tenanted/blob/abd2aac6e4b4de22f1aff14d2ca75fa95ed0885b/src/manager.rs) — 1660 lines retrieved.
- [src/middleware.rs](https://github.com/cole-robertson/laravel-tenanted/blob/abd2aac6e4b4de22f1aff14d2ca75fa95ed0885b/src/middleware.rs) — 1112 lines retrieved.
- [tests/security_hardening.rs](https://github.com/cole-robertson/laravel-tenanted/blob/abd2aac6e4b4de22f1aff14d2ca75fa95ed0885b/tests/security_hardening.rs) — 2097 lines retrieved.

### C5 — laravel-rust-multitenancy v0.1.0 (4 files)

- [Cargo.toml](https://github.com/yousefkadah/laravel-rust-multitenancy/blob/c23e35d521331d17dda03cdd5de335f908f1302c/Cargo.toml) — 59 lines retrieved.
- [src/bootstrappers/scope.rs](https://github.com/yousefkadah/laravel-rust-multitenancy/blob/c23e35d521331d17dda03cdd5de335f908f1302c/src/bootstrappers/scope.rs) — 98 lines retrieved.
- [src/bootstrappers/database.rs](https://github.com/yousefkadah/laravel-rust-multitenancy/blob/c23e35d521331d17dda03cdd5de335f908f1302c/src/bootstrappers/database.rs) — 85 lines retrieved.
- [src/identification/middleware.rs](https://github.com/yousefkadah/laravel-rust-multitenancy/blob/c23e35d521331d17dda03cdd5de335f908f1302c/src/identification/middleware.rs) — 120 lines retrieved.

