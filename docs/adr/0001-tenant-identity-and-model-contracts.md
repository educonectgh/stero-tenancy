# ADR-001 — Tenant identity and model contracts

**Status:** Proposed for owner review, implementation slice authorized; supersedes the proposal on [PR #5](https://github.com/educonectgh/rust-tenancy-lab/pull/5).  
**Baseline:** main at [69da0b7](https://github.com/educonectgh/rust-tenancy-lab/commit/69da0b726da63261a0b408b369e625ead3d6c165) and [SPEC.md](../../SPEC.md).  
**Trace:** TEN-01–05, TEN-07/08, CTX-02/03/13, DB-21, SEC-02/05/12, Q-01/Q-07.

## Context and decision

Preserve the application's typed primary key and explicitly map it to canonical ownership; a public slug, display value, model copy or known ID is not a credential. The original [PR #5 proposal](https://github.com/educonectgh/rust-tenancy-lab/blob/2abdc76ae3e4ad990b7768092c71e84935382665/docs/adr/0001-tenant-identity-and-model-contracts.md) recommended native associated model keys instead of a PHP model hierarchy or a closed built-in key enum. Keep that direction; no new ORM, schema or permanent encoding is chosen.

In this authorized increment the existing case-sensitive validated string newtype remains the **local** canonical ID within a single in-process issuer. A resource identity includes that issuer's private instance, local ID and monotonically allocated incarnation. Distinct issuers cannot share ownership even if IDs and counter values coincide. The mutex-serialized authority store is deliberately not a persistent registry; activation/retirement/rotation are trusted control-plane operations. A new activation never reuses an earlier incarnation while that issuer lives. Overflow refuses issuance of a new generation; poisoned state fails closed.

A read-only verifier produces an opaque tenant snapshot (identity and generation), not a grant. The application observes the snapshot before policy evaluation and the privileged issuer converts it into a consumable grant only if the same generation remains active. A stale snapshot cannot be upgraded to the replacement incarnation. Registry lookup is separate and scoped to its bound issuer. HTTP integrates both policy and lookup; manual entry requires an independently issued grant. See [ADR-002](0002-authorized-tenant-execution.md).

## Alternatives and consequences

- Retaining only a string ID everywhere is simple but cannot represent typed key policies, incarnation or distinct registries. The present slice retains the string newtype only as a provisional local ID.
- A closed enum or mandatory surrogate column would constrain existing application schemas. Keep an extensible typed mapping as the longer-term contract, using the framework's public model/key metadata where applicable.
- A process-local registry allows deterministic negative tests but cannot coordinate authoritative lifecycle changes across nodes or restarts. Never claim distributed freshness from its implementation.

Before persistence, define a stable, collision-safe registry namespace/key mapping, typed keys and maximum lengths, DB collation consistency, atomic CRUD/domain uniqueness, active/inactive state and durable generation. No live resource reassignment or production cutover is authorized. Normal application policy must decide membership/action; holders of the issuer are trusted privileged code, not sandboxed.

## Evidence and open acceptance

The new authority tests exercise foreign issuers, inactive/recreated IDs, stale snapshots and stale grants (including denied work with zero side effects); the HTTP and SQLite tests check generation binding. These are proposed acceptance tests until executed on the committed CI revision. TEN-01–05 and TEN-07/08 are not fully satisfied: typed application keys, persistent CRUD, generators, metadata and domain ownership remain outstanding. SEC-05/12 need real durable lifecycle fencing/drain and independent-node tests; do not treat the local generation counter as an externally persisted ID.

## Primary sources

- [Laravel Rust 0.4.0 Model/ModelKey](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/model/mod.rs) and [public model facade](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/model/mod.rs).
- [Stancl v3 tenant contract](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Contracts/Tenant.php), [pinned v4 tenant contract](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Contracts/Tenant.php) and [v4 config](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/assets/config.php).
- [Research §5.1 and §6.1](../research/Rust_Tenancy_Technical_Research_Report.md); ADR-001 historical rationale in PR #5.
