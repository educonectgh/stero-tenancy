# Phase 5C review evidence

[PR #39](https://github.com/educonectgh/rust-tenancy-lab/pull/39) depends on `feat/phase5b-maintenance` after #38 merged. The `ops_13_combined_expiry` test exercises native preview, purge and surviving token redemption. Only synthetic SQLite, Laravel HTTP requests, disk objects and local transport fixtures are used. No change to licensing, publication, production schemas or dependency versions is proposed.

[Seven hosted checks](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52252469683) passed at `64819de`. [Package CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52252469581) also passed on that revision. The [expanded workflow](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52255196285) was blocked before its build started by GitHub account billing.

## Review boundaries

Run `cargo test --locked --test <suite> <filter>` on Rust 1.100.1. The [workflow](../.github/workflows/phase5c.yml) checks for at least one passing test with no failures or ignored tests. All 22 original local filters ran on the implementation at `e189e7f`. The queued listener adds a separate durable worker case to FEAT-06. No owner sign-off is implied.

| Row | Suite and filter | Covered boundary |
|---|---|---|
| ID-14 | identification · `id_14_` | Distinct named ingress declarations registered with native GET handlers. Name and overlapping path rejection and denied tenant. |
| ID-15 | identification · `id_15_` | Domain, path projection, named parameters, universal policy, failure and boot validation. |
| RES-06 | durable_admission · `res_06_` | Local allowlisted objects, missing and traversal rejection, private no-store HTTP response. `serve_asset` admits the exact policy revision after request authorization. The application registers the route behind trusted TLS ingress. |
| RES-07 | durable_admission · `res_07_` | Authenticated URLs tied to disk, host, tenant, object, revision and expiry. No object versioning. |
| RES-13 | durable_admission · `res_13_` | Interleaved native Resend HTTP clients with distinct credentials and senders. Native HTTP sends plus an ID-only worker test with a delayed first response and Laravel retry. Provider acceptance is outside this fixture. |
| RES-14 | domains · `res_14_` | Dedicated encrypted proof over a canonical HTTPS URL, tenant ID, store and revision. Separate from Laravel global route signatures. |
| RES-15 | domains and durable_admission · `res_15_` | Request-free generation with exactly one registered domain. A registered worker sends the approved URL using the configured mailer. |
| RES-16 | durable_admission · `res_16_` | Native Reverb client requests to a loopback HTTP receiver. Server acceptance of the signatures is outside this fixture. |
| RES-17 | durable_admission · `res_17_` | Private and presence channel grammar, exact prefix and application membership. The native Laravel Channels handler signs HTTP grants on the fixed Reverb connection. Live WebSocket delivery remains unverified. |
| RES-19 | durable_admission · `res_19_` | Laravel query builder over physically separate SQLite index tables. Stale handle, invalid term, overlapping IDs, update and delete. |
| RES-20 | domains · `res_20_` | Public fingerprinted entry policy from a trusted Vite manifest. No development server or private bundle hosting. |
| FEAT-01 | domains · `feat_01_` | Typed nonzero global key, authorized mapping, unrelated target rejection and acknowledgement. |
| FEAT-02 | domains · `feat_02_` | Versioned public projections, source mapping, echo suppression and reordered write rejection. |
| FEAT-03 | domains · `feat_03_` | Distinct create and update policies for approved public fields. Never place secrets in the sync schema. |
| FEAT-04 | domains · `feat_04_` | Tenant or central attachment, own mapping only, delivery before acknowledgement, detach retries. |
| FEAT-05 | domains · `feat_05_` | Soft deletion, restore and force-deletion tombstone. Destination deletion must be implemented by the application listener. |
| FEAT-06 | domains and durable_admission · `feat_06_` | Kind-specific mappings, same global key, revision rejection and a typed queue registration. A custom tenant pivot stores an integer local key, global key, version and public projection. Extra application fields require a listener. |
| FEAT-07 | domains and durable_admission · `feat_07_` | Source identity, action and local ID. Delivery failures record the key and target. Application reconciliation must be idempotent. |
| FEAT-08 | domains · `feat_08_` | Policy denial, tampering, wrong tenant, concurrent single redemption and replay denial. |
| FEAT-09 | domains and durable_admission · `feat_09_` | Session binding, expiry, purge and revocation on the central service. The combined OPS-13 check covers the console. The HTTP actor guard rotates on use and revokes on logout. |
| FEAT-10 | domains · `feat_10_` | Exact registered domain, allowlisted literal path and bounded page query. No forwarded request credentials. |
| FEAT-12 | secrets · `feat_12_` | Dedicated authenticated encryption for named application fields, purpose separation, redacted debug output and previous-key rotation. |

## Recovery and security

Use the application's authoritative policy when accepting a source mutation and again before each delivery. Persist only public projections. Events can be coalesced to the latest version. Use `reconcile_sync` for a fresh authorized read of the latest pending version. `TenantConnection::apply_projection` implements compare-and-swap writes to a dedicated pivot under durable tenant admission. Duplicates are harmless if the version and payload match. Reject stale versions and retry discovery after contention. This covers an interruption between the physical commit and central acknowledgement. There is no cross-database atomic commit. Tenant rotation invalidates mappings and requires explicit review.

Issuance, redemption and administrative revocation must remain central-only. Mount `ActorGuard` after durable tenant admission and authenticated actor verification. Its policy must verify the actor and target independently for every request. The host-only secure cookie rotates on each successful authorization. Parallel requests sharing a cookie compete for one rotation. Call `ActingAs::logout` only from a CSRF-protected action. A lost response may require reauthentication. Do not put bearers in URLs or events. Revocation terminates checks of a session secret. Independently revalidate membership and tenant admission before privileged operations. The specific expired-token CLI binding is documented in [Phase 5B](PHASE_5B.md).
