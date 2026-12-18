# ADR-001 — Tenant identity and model contracts

- Status: **Proposed** — owner review required before implementation.
- Date: 2026-12-18
- Owner/reviewer: EduConect Ghana
- Repository baseline: [ea7a965a0eb8](https://github.com/educonectgh/rust-tenancy-lab/tree/ea7a965a0eb868ec09cbc643eb2a6716a0fe9a1f) (SPEC.md merged in PR #4).
- Related requirements: TEN-01–05, TEN-07–08; dependent CTX-02–04/13, ID-08, DB-09/13/16/21, OPS-01/05; SEC-01/02/05/09/11/12.
- Related feasibility: P0-E00 (initial build only), P0-E03 (scope and propagation unresolved).
- Normative behavior: [SPEC.md](../../SPEC.md). This ADR proposes an identity architecture, not a new specification or finalized Rust API.

## Context and problem

Applications must be able to use their own tenant and domain records: a school with an existing numeric primary key, a company with a UUID, or an organization with a domain-specific identifier. The tenant key must be stable, unique within its registry and usable across resource types without accidental collisions. An application may have a primary key that differs from its public lookup slug or tenant ownership foreign-key column.

A tenant identifier is not a credential. Resolving a tenant record, knowing an ID, or copying a model cannot give permission to initialize a tenant, access its resources, alter lifecycle metadata, or execute central operations. Deleting and recreating a record with the same public ID must not reactivate old jobs, handles or authorization.

We need a small foundation that accommodates the native framework without duplicating its ORM, exposing PHP-style dynamic model methods, or introducing speculative shared abstractions.

## Primary-source findings

Inspected at the pinned revisions on 2026-12-18:

1. Laravel Rust [database model source](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/model/mod.rs) defines Model with an associated Key implementing ModelKey. Model metadata distinguishes key column, connection and route key. ModelKey supports i16/i32/i64/u16/u32/u64, String, UUID and ULID, and describes custom newtype support. Integer keys can be DB-assigned; built-in UUID model keys generate UUIDv7, ULID generates a value, and String requires supplied input. KeySource distinguishes database, generated and input values. This is source evidence, not a guarantee that every custom type works on every engine.
2. The public [laravel::model facade](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/model/mod.rs) re-exports Model, ModelKey, Meta and KeySource. Its model documentation describes typed struct fields and queries. Prefer this public surface to hidden framework internals; no second ORM.
3. Stancl v3.10.1 [Tenant contract](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Contracts/Tenant.php) and [default tenant model](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Database/Models/Tenant.php) distinguish key name/value, central connection, generated IDs, internal metadata and lifecycle. The v3 [internal keys](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Database/Concerns/HasInternalKeys.php) and [data column](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/src/Database/Concerns/HasDataColumn.php) traits establish reserved metadata and virtual attribute capabilities, not a required Rust storage representation.
4. Pinned Stancl v4 [Tenant contract](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/Contracts/Tenant.php) admits integer/string keys; [configuration](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/assets/config.php) permits custom tenant/domain models, ownership column and configurable generators (UUID, UUIDv7, ULID, random integer/string/hex), including database-generated IDs. Resolver lookup columns can differ from the identity key.
5. Laravel Rust [manifest](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/Cargo.toml) specifies 0.4.0, edition 2024 and Rust 1.99. The [E00 run](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/49876715550) succeeded on Rust 1.99.1 for a narrow facade smoke test. No package model, custom key, registry, authorization or resource isolation has been validated; the committed-lockfile repeat is outstanding.

The research report §5.1 already proposed typed IDs and separate canonical resource encoding. The above sources support the design direction but do not prove the package contract.

## Alternatives

| Option | Benefits | Costs / risks |
|---|---|---|
| String as the sole core and application ID | Simple serialization and homogeneous collections. | Discards native key typing, permits accidental mixing of IDs and ambiguous conversions (e.g. numeric vs text), may force existing applications to change schema. |
| Closed enum of built-in key types | Explicit variants prevent some type collisions, centralized parsing. | Adding business-specific IDs requires modifying the package; extra conversion and branching; does not match the framework's extensible associated key type. |
| Typed application keys with a separate validated canonical ownership identity (recommended) | Preserves native types and application newtypes, allows explicit mapping at resource boundaries, avoids assuming all backends accept application key strings. | Requires stable mapping rules, equality/uniqueness tests and careful migration of persisted identity encoding. Generic API complexity must be controlled. |
| Fixed internal surrogate ID plus arbitrary application lookup IDs in every registry | Strong uniform ownership identifier, useful for legacy import and multiple external aliases. | Requires a second persistent mapping, synchronization and additional uniqueness/transaction constraints. Unnecessary if a stable typed key suffices; may be useful as an application adapter later. |

## Proposed decision

Use a **strongly typed application tenant key**, with one key type and explicit mapping per configured registry. Accept app-defined types through a small contract, and separate application identity, canonical ownership, lifecycle freshness and authority. Do not require every tenant model to inherit or be wrapped in a package-owned ORM model.

### 1. Identity and ownership

- The stable tenant key retains the application's exact identity semantics; supported type and parsing policy are configured by trusted application code, not untrusted request input. A distinct lookup slug, hostname or alias is not the ownership identity. Native ORM adapters should use the app's typed key and documented metadata where appropriate. Core identity need not implement the framework's database-specific trait merely to exist as a value.
- The canonical ownership identity must identify the registry/application namespace and the validated canonical key, with unambiguous component boundaries and key-type semantics. Equality, hashing, registry lookup and resource mapping must agree. The same logical identity must map consistently across processes and restarts; distinct tenants must not collapse to one owner. Use exact canonical bytes or an equivalently collision-safe mapping. A backend-specific short identifier may require a persistent mapping with uniqueness checks; truncation or an unverified hash alone is not proof of uniqueness.
- Avoid adding a mandatory second primary key/column at this stage. Permit explicit registry mappings (including application-supplied surrogate keys where appropriate); the contract must not assume a particular storage schema. Exact wire format and backend naming remain open.
- Do not use Display, Debug, untrusted SQL/path strings, language type names or unstable in-memory hashes as persistent identity encodings. Validate keys at boundary; reject unsupported, empty/malformed or ambiguous forms. Define a documented normalization and length policy per type/mapping; do not silently trim, case-fold or Unicode-normalize arbitrary string IDs. Verify database collation and unique constraints agree with configured identity semantics; a conflicting alias is rejected, not merged.
- An ownership identity has a separate lifecycle generation or equivalent freshness marker. A new incarnation of an external ID cannot share a retired incarnation's marker. Persist/check freshness at sensitive boundaries and avoid wraparound/reuse; if authoritative validation is unavailable, deny new access. Exact marker type, revision/epoch granularity, credential rotation, lease and in-flight drain policies require the context/lifecycle decision. Never use a mutable model copy as current authorization.
- Do not derive credentials, permissions or authorization from an identifier or its apparent entropy. Identifiers can be visible or predictable; callers still require independent authorization.

Examples of expected distinctions (illustrative, not a wire format): integer 1 and string "1" in distinct identity policies; exact string "001" versus "1" when those represent distinct records; equivalent UUID textual forms parsed to the same UUID value; the same local ID in different configured registries; an external ID reused after retirement with a different freshness marker. A numeric parser may reject noncanonical forms or explicitly normalize them; it must not create ambiguous ownership.

### 2. Model and central registry responsibilities

| Responsibility | Contract |
|---|---|
| Tenant model | Application supplies a stable typed identity and access to required tenant information; optional app profile/custom JSON is independent of tenancy-owned state. A value or reference to a tenant model carries no access grant. |
| Central registry | Authoritative retrieval and lifecycle mutations; explicitly central and authorized, no tenant DB required. Enforce unique canonical identity and atomic state transitions. Provide distinct outcomes for duplicate, missing, invalid/stale, unauthorized and unavailable operations (external exposure may redact details). |
| Custom metadata | Application-owned typed fields or virtual/JSON attributes supported without forcing all models into a JSON blob. Reserve the tenancy-owned identity, lifecycle, freshness and resource mapping fields; reject or safely separate attempts to overwrite them via generic custom-data writes. Secrets are separately controlled; encrypted storage is TEN-06, not part of this ADR. |
| Domain model | Custom domain records and single-domain-column/multiple-domain mapping may present the same semantic ownership lookup. Canonical domain normalization, uniqueness, primary domain and transfer must be tested against TEN-07/08; full resolver trust/host parsing belongs to Phase 2. Do not bake a domain field into every tenant identity. |
| ID generation | External input, trusted app/DB-generated keys and configurable generators are separate creation policies; explicitly provided valid IDs are retained. Generators are not responsible for proving unique registration; enforce atomic uniqueness at the registry, bounded retry or explicit conflict. Respect TEN-04's full set of generator kinds. |

Prefer ordinary Rust traits, composition and native Laravel Rust models through a small integration adapter. A minimal model identity contract must not require database provisioning methods, routing hooks, secret serialization, dynamic property access, async initialization or authorization methods on the model itself. Determine necessary Rust trait bounds only when implementing the consumer; avoid blanket implementations that accidentally certify arbitrary models as tenants. Exact APIs, trait bounds, topology, dependencies and schema remain open.

### 3. Trust and lifecycle boundary

A registry record is a candidate for execution. A separately authorized operation must validate actor/capability, current tenant, intended action and freshness; inactive/pending/deleting/retired records cannot grant ordinary access. Explicit central capability is not obtained from absent tenant ID, a lookup failure, a model method or a user-supplied flag. Administrative registry mutations require independently granted authority and a target. Model-owned data is useful for lookup, not an authorization policy.

Conceptual sequence: untrusted identifier → validated typed candidate → authoritative registry record → separate authorization/freshness validation → authorized execution scope. The first three operations do not grant access to tenant data-plane resources; the central registry itself remains access-controlled. The separate execution/authorization ADR will settle scope ownership, propagation, revocation and cleanup; no global mutable current tenant is acceptable.

## Validation and implementation boundary

No Rust code, dependency, manifest, workflow or test is introduced by this decision. No requirement is marked verified. Following owner approval of the first-slice decisions and P0 review, establish reproducible tests and implement the smallest useful identity/registry slice. A memory-backed fixture can exercise contracts but is not evidence of persistent or distributed uniqueness.

| Test | Requirement | Observable acceptance |
|---|---|---|
| A01 — typed identity and mapping | TEN-03 | Numeric, exact text, UUID and application newtype round-trip without lossy coercion. Equivalent allowed forms resolve consistently; invalid and conflicting key forms fail. Configured tenant key/ownership column mapping does not redirect to another record. |
| A02 — canonical ownership | TEN-03, SEC-01/05 | Distinct key/registry combinations and ambiguous separators, Unicode/case and overly long inputs cannot alias. Same valid identity stable across independent mapping instances; backend-specific mappings reject collisions. Retired incarnation never grants new access after recreation. |
| A03 — application models | TEN-02/07/08 | App-defined school tenant and domain model, then separate single-/multi-domain fixtures, map correctly without inherited package model. Missing mapping/duplicate normalized domain rejects. Lifecycle and resolution integration tested when available. |
| A04 — central registry | TEN-01, SEC-02/11 | Central scope creates, reads and updates A without tenant database; B unchanged. Duplicate simultaneous creation admits one winner, failed write leaves no partial state, unauthorized mutation denied. Persistence and contention exercised in a real supported engine before claiming that behavior. |
| A05 — providers of IDs | TEN-04 | Test supplied and generated policies for all required generators; valid external value preserved. Force duplicate and exhausted retry; no overwrite. Concurrent registration preserves uniqueness. Database-assigned keys tested on actual engine. |
| A06 — metadata protection | TEN-05, SEC-11 | Typed profile and custom JSON round-trip. Reserved metadata mutation by generic payload, malformed values and unauthorized update rejected without altering ownership. Logs/errors redact credentials and sensitive data. |
| A07 — identity is not authority | CTX-02/03, SEC-02/05 | Known valid ID, copied record, missing capability, stale incarnation and conflicting scope cannot perform protected operation or receive implicit central access. Full lifecycle/async assertions remain for the next decision and Phase 1 gate. |

Suggested reviewable first increment: implement typed key validation and canonical identity equality with dependency-light unit tests; add app-model mapping, central registry, generation policies and authorization-aware lifecycle in subsequent increments. Avoid implementing all seven tests or all Phase 1 rows in a single PR. Required features are not discarded because they are later increments.

Before implementation: owner accepts this direction and the execution/authority/freshness decision, reviews outstanding E00/P0-E03 limitations, authorizes Phase 1, and agrees on a reproducible test route and temporary private package name/topology. Verify any material framework uncertainty through public integration tests or narrowly focused spikes. E00 must not be counted as tenant validation.

## Consequences and risks

- Typed IDs preserve compatibility with existing application schemas, but generic propagation can create type complexity. Use generics at the relevant consumer boundary and delay dynamic dispatch abstractions until a real need appears. Multiple concurrent registries with heterogeneous key types are not promised by this ADR; their namespaces must nevertheless remain distinguishable wherever supported.
- Registry adapters must enforce identity invariants even with case-insensitive collations, custom key codecs, concurrent inserts, imports or migrations. Unsupported mappings fail securely. Once persisted mappings are introduced, changing encoding or namespace requires a migration plan and compatibility evidence.
- Built-in framework UUID generation is currently v7 based on inspected source. It does not by itself cover every required UUID/random generation option. Reuse appropriate native facilities after testing and justify any necessary dependency; no dependency addition is approved here.
- Separation of identity from authority prevents privilege being inferred from type or successful lookup, but it is not in itself proven security. The scope and authorization ADR and negative runtime tests are required.
- Reopen this ADR if native model adapters cannot map required keys safely, equality cannot be reconciled with persistent uniqueness, generics prevent ergonomic public use, or a separate durable surrogate identity proves necessary. Changes must preserve SPEC.md requirements or be reviewed explicitly.

## Owner decision requested

Approve or revise the typed identity direction, app-defined models, canonical ownership mapping, and explicit separation of identity/lifecycle/authority. Leave exact encoding, public API and model/registry storage design to the first implementation with review and tests. Approval of this ADR alone is not approval of Phase 1 runtime execution or release.

## References

- [Engineering specification](../../SPEC.md), especially TEN-01–05, TEN-07–08, SEC-02/05 and Q-01.
- [Research report](../research/Rust_Tenancy_Technical_Research_Report.md), §5.1, §6 and Appendix A.
- [Source responsibilities](../../src/README.md), [test guidance](../../tests/README.md), [historic feasibility plan](../P0_EXPERIMENT_PLAN.md).
- Pinned upstream source links in Primary-source findings above.
