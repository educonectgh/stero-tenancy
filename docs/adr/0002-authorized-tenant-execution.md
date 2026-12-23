# ADR-002 — Authorized tenant execution and asynchronous scope

**Status:** Proposed for owner review, implementation slice authorized; supersedes the proposal on [PR #5](https://github.com/educonectgh/rust-tenancy-lab/pull/5).  
**Baseline:** main at [69da0b7](https://github.com/educonectgh/rust-tenancy-lab/commit/69da0b726da63261a0b408b369e625ead3d6c165) and [SPEC.md](../../SPEC.md).  
**Trace:** CTX-02–04/13, ID-04/13, DB-01/07/21, OPS-16, SEC-01–05/07/09–12.

## Decision

Preserve the original [ADR-002 rationale](https://github.com/educonectgh/rust-tenancy-lab/blob/2abdc76ae3e4ad990b7768092c71e84935382665/docs/adr/0002-authorized-tenant-execution.md): immutable scoped futures rather than a mutable global tenant or shared Laravel context. Identity, authorization, scope lifetime and resource ownership are separate concepts.

The authorized first security slice implements:

- **Issuer and verifier:** application bootstrap holds a privileged `Authority`; resource owners receive only its `AuthorityVerifier` and a generation-bound `TenantSnapshot`. The issuer is a trusted capability. Application policy separately decides actor, action and tenant before issuance; the library does not enforce endpoint permissions or sandbox arbitrary Rust code. It never derives authority from an ID or a successful lookup.
- **Explicit grants:** `run_central(CentralGrant, ...)` and `run_tenant(TenantGrant, ...)` consume private-field, non-cloneable grants. A caller with a read-only verifier or a foreign issuer cannot grant access to resources bound to the original issuer. A tenant grant captures an active incarnation before policy evaluation; the issuer rejects stale snapshots on issuance, and entry rechecks freshness. Central grant rotation invalidates previously issued central grants/scopes. Rotation is all grants for that tenant (or central); individual actor revocation, action-scoped grants, persistent authority and distributed propagation remain future design.
- **Scope:** distinct independent root, central-to-tenant and same-tenant nesting. Entry rejects foreign issuer, tenant-to-other-tenant and tenant-to-central transitions in this slice even with a second grant; authorized switching may be implemented later if independently validated. Each execution records its exact parent and a liveness flag. Resume under a different parent, closed ancestor or stale generation fails. Task-local futures restore the enclosing context on poll and drop. A raw spawned task is unscoped; independent work needs explicit issuance and entry, not automatic propagation.
- **Lifecycle and operation admission:** a mutex serializes the in-process generation check with retire/rotate. Every protected entry, resource selection and pending guarded operation poll checks freshness and scope. A check that succeeds before an invalidation may have already admitted an effect; no new check succeeds for that generation after invalidation. Rotation is not cancellation of external effects. Closed ancestors do not confer authority to descendants during late drop. Cleanup can release already acquired resources, not revive authority.
- **HTTP:** trusted bootstrap shares the issuer with the resolver. Capture the generation before policy/registry awaits; deny if it changed before grant issuance or entry. Policy denial still skips the registry; unknown or inactive/stale targets deny without routing to tenant work. Use explicit central scope and bind the raw registry to the issuer's verifier in a private-adapter BoundRegistry (lookups cannot substitute a verifier). Built-in/global middleware preceding the route resolver and streamed-body execution remain outside the supported tenant route boundary.
- **Database:** keep Laravel's native manager and transaction handles private. Catalog construction snapshots the active issuer/incarnation for each configured tenant. Every read, update and callback transaction remains guarded; reuse under a freshly authorized request of the same generation is intentional, not revival of an old execution. Old-generation handles and foreign-issuer handles deny. The catalog still assumes trusted stable paths, no duplicate ownership across separately configured catalogs, and no live file reassignment.

## Native finalization and limits

Laravel Rust 0.4.0 root commit [spawns a native finalization task](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/transaction.rs#L316-L355); neither query/start hooks nor a surrounding poll guard can retroactively undo a commit already dispatched. A revoked/canceled callback before finalization can roll back; an error during finalization is **not proof** of no committed mutation. No blind retries, destruction, credential replacement or resource reassignment based on this slice. Explicit leases that survive native finalization, after-commit work, drain/quarantine, and durable reconciliation are blockers for those features; no unrestricted native transactions, raw SQL, detached tenant work, streaming or job restoration is claimed.

No new runtime, ORM or dependency is introduced. Direct Tokio test features document the concurrency test requirements. Reproducible CI checks the committed lockfile using the manifest minimum and the development patch. Ownership and API changes are intentionally breaking within the private 0.0.0 laboratory. No release, license, publication or deployment change.

## Alternatives retained

Reject mutable global or Laravel shared-context authority. Explicit authority arguments at sensitive boundaries complement future-local convenience. Keep secure denial instead of copying upstream central-callback exception behavior. Full authorized multi-tenant/central nesting, actor/action grants and joined child propagation require their own tests and decision.

## Acceptance and unresolved work

Tests in `tests/authority.rs`, `tests/foundation.rs`, `tests/http_tenancy.rs` and `tests/database_isolation.rs` cover stale/foreign capability denial, revoked suspended operations, same-ID different-parent resume, old-incarnation HTTP authorization, stale retained DB handles and 1,000 interleaved synthetic scope operations (not 1,000 real database operations). Compile-fail examples reject passing a bare ID or using the verifier to issue a grant. Existing native-hook evidence remains important. See [project status](../PROJECT_STATUS.md) for CI and partial traceability. A test definition or proposed workflow is not proof it passed.

No complete CTX/DB/SEC requirement is accepted solely by this slice. SEC-01 needs integrated resource workload evidence; SEC-03/04 still need timeout/unwind, lease and framework/detached propagation cases; SEC-05/12 still require durable policy/generation, atomic admission at real boundaries and two-node testing; SEC-07 requires resource lifetime, finalization and pool limits. Review both ADRs together before accepting a stable contract.

## Primary sources

- [Pinned Laravel Rust Context](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/context/mod.rs#L37-L76), [scope](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/context/mod.rs#L497-L553), [task propagation](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/core/src/task.rs), [native transactions](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/transaction.rs).
- [Stancl v3 tenancy](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Tenancy.php) and [pinned v4 tenancy](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Tenancy.php).
- [Research §3.3 and §6](../research/Rust_Tenancy_Technical_Research_Report.md); historical ADR-002 in PR #5.
