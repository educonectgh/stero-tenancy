# ADR-001 — Tenant identity and model contracts

**Status:** Proposed for owner review, implementation slice authorized; supersedes the proposal on [PR #5](https://github.com/educonectgh/rust-tenancy-lab/pull/5).  
**Baseline:** main at [69da0b7](https://github.com/educonectgh/rust-tenancy-lab/commit/69da0b726da63261a0b408b369e625ead3d6c165) and [SPEC.md](../../SPEC.md).  
**Trace:** TEN-01–05, TEN-07/08, CTX-02/03/13, DB-21, SEC-02/05/12, Q-01/Q-07.

## Context and decision

Preserve the application's typed primary key and explicitly map it to canonical ownership; a public slug, display value, model copy or known ID is not a credential. The original [PR #5 proposal](https://github.com/educonectgh/rust-tenancy-lab/blob/2abdc76ae3e4ad990b7768092c71e84935382665/docs/adr/0001-tenant-identity-and-model-contracts.md) recommended native associated model keys instead of a PHP model hierarchy or a closed built-in key enum. Keep that direction; no new ORM, schema or permanent encoding is chosen.

The typed-identity increment replaces the provisional string-only local ID with a canonical tuple of optional namespace, key kind and value. A resource identity still includes that issuer's private instance, full local ID and monotonically allocated incarnation. Distinct issuers cannot share ownership even if IDs and counter values coincide. The mutex-serialized authority store is deliberately not a persistent registry; activation/retirement/rotation are trusted control-plane operations. A new activation never reuses an earlier incarnation while that issuer lives. Overflow refuses issuance of a new generation; poisoned state fails closed.

A read-only verifier produces an opaque tenant snapshot (identity and generation), not a grant. The application observes the snapshot before policy evaluation and the privileged issuer converts it into a consumable grant only if the same generation remains active. A stale snapshot cannot be upgraded to the replacement incarnation. Registry lookup is separate and scoped to its bound issuer. HTTP integrates both policy and lookup; manual entry requires an independently issued grant. See [ADR-002](0002-authorized-tenant-execution.md).

## Typed identity and application-owned models

- The public key mapping supports exact case-sensitive strings, signed and unsigned fixed-width integers, the pinned Laravel Rust public UUID/ULID types, and custom keys. Equal integers of the same signedness map identically across widths; signed and unsigned keys remain distinct. The default namespace is distinct from every named namespace. Tags/namespaces are 1–64 ASCII bytes, begin with a lowercase letter and contain lowercase letters, digits, dots, underscores or hyphens. Payloads are 1–256 UTF-8 bytes without surrounding whitespace or control characters; there is no implicit Unicode normalization. Existing long text keys now fail explicitly.
- `as_str()` is only a canonical payload, not a complete ownership or policy key. Equality and hashing use all tuple components; the versioned, length-delimited `canonical_bytes()` is collision-safe for validated identities but not an approved persistent/wire protocol, file name, credential, issuer or generation.
- `TenantModel` and `TenantDomain` associate native key types without a package ORM or mandatory primary key column. `ModelRegistry` wraps the trusted application query adapter and derives the canonical identity from the returned model instead of echoing a candidate. `BoundRegistry` independently rejects mismatches; wrong namespaces are rejected before the query. Invalid returned models fail closed. Custom mappings and the central adapter are trusted; injectivity and correct query semantics remain an application responsibility.
- HTTP defaults to text. A trusted bootstrap can select a typed parser and namespace. The strict parser accepts only the key's canonical textual form (no numeric leading zero, sign aliases or UUID alternate case). The same full identity is passed to policy, registry, snapshot and grant issuance. A deliberately different route mapping is possible, but it must not turn a slug or display value into authorization. Domain records can map to associated keys; domain-to-host resolution, validation and ownership are deferred.

## Alternatives and consequences

- Retaining only a string ID everywhere is simple but cannot represent typed key policies, incarnation or distinct registries. Existing string parsing remains an explicit text mapping, not automatic type detection.
- A closed enum or mandatory surrogate column would constrain existing application schemas. Use associated key types and an extensible `TenantKey` mapping rather than requiring model inheritance. The built-in key kinds are supplemented by explicit application-defined tags.
- A process-local registry allows deterministic negative tests but cannot coordinate authoritative lifecycle changes across nodes or restarts. Never claim distributed freshness from its implementation.

Before persistence, approve the durable encoding and DB collation consistency, atomic CRUD/domain uniqueness, active/inactive state and durable generation. No live resource reassignment or production cutover is authorized. Normal application policy must decide membership/action; holders of the issuer are trusted privileged code, not sandboxed.

## Evidence and open acceptance

The new authority tests exercise foreign issuers, inactive/recreated IDs, stale snapshots and stale grants (including denied work with zero side effects); the HTTP and SQLite tests check generation binding. These are proposed acceptance tests until executed on the committed CI revision. The typed slice adds focused tests for custom tenant/domain records, integer/string/UUID/ULID mappings, namespace and tag collisions, invalid/mismatched registry records, typed routes backed by a Laravel Rust model with a custom key column, and SQLite isolation for equal key payloads. TEN-02 and TEN-03 receive partial acceptance evidence; persistent CRUD, generators (TEN-04), metadata, domain ownership/resolution and durable mapping remain outstanding. See the stacked PR's exact CI results before treating tests as executed. SEC-05/12 need real durable lifecycle fencing/drain and independent-node tests; do not treat the local generation counter as an externally persisted ID.

## Primary sources

- [Laravel Rust 0.4.0 Model/ModelKey](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/model/mod.rs) and [public model facade](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/model/mod.rs); [model guide, including custom primary keys](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/docs/models.md) and [public UUID/ULID facade](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/str.rs).
- [Stancl v3 tenant contract](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Contracts/Tenant.php), [pinned v4 tenant contract](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Contracts/Tenant.php) and [v4 config](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/assets/config.php).
- [Research §5.1 and §6.1](../research/Rust_Tenancy_Technical_Research_Report.md); ADR-001 historical rationale in PR #5.
