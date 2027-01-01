# Phase 5C review evidence

## Owner sign-off

On 28 December 2026, the project owner signed off Phase 5C for the tested Linux and SQLite lab on Laravel Rust 0.7.0 and Rust 1.100.1. The acceptance covers ID-14, ID-15, RES-06, RES-07, RES-13 to RES-17, RES-19, RES-20, FEAT-01 to FEAT-10 and FEAT-12 within the limits below.

- Signed URLs and local allowlisted storage assets use a registered HTTPS origin and an application-supplied safe path. Vite support covers public fingerprinted production entries. Arbitrary storage origins, shared-host path-mode signing and additional Vite modes remain open.
- The accepted evidence covers loopback Resend and Reverb transports and signed HTTP channel authorization. Live provider acceptance and WebSocket delivery remain open. An uncertain send requires reconciliation before resending.
- The accepted sync contract uses versioned tenant pivots, durable queued claims and tombstones. Application listeners own additional fields and business-record deletion. The impersonation guard requires authenticated actor verification, durable tenant admission and application policy on each request.

The owner accepted the [exact-commit local evidence](PROJECT_STATUS.md#phase-5-sign-off-evidence) at `6eb63ab937bfa5e8fc44746a1c8a11bc96be05c3` and the follow-up checks at `c7e078961188a8fa187eb7e299b173bb7129be37` in place of hosted CI for this sign-off. The [full-parity gaps](PROJECT_STATUS.md#remaining-full-parity-work) remain open.

[PR #39](https://github.com/educonectgh/rust-tenancy-lab/pull/39) merged into main at `6eb63ab` after [PR #40](https://github.com/educonectgh/rust-tenancy-lab/pull/40). The `ops_13_combined_expiry` test exercises native preview, purge and surviving token redemption. The suite uses synthetic SQLite, Laravel HTTP requests, disk objects and local transport fixtures.

[Seven hosted checks](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52252469683) passed at `64819de`. [Package CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52252469581) also passed on that revision. The [expanded workflow](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52255196285) was blocked before its build started by GitHub account billing.

## Review boundaries

Run `cargo test --locked --test <suite> <filter>` on Rust 1.100.1. The [coverage check](../scripts/required-tests.txt) checks for at least one passing test with no failures or ignored tests. All 22 original local filters ran on the implementation at `e189e7f`. The queued listener adds a separate durable worker case to FEAT-06.

| Row | Suite and filter | Covered boundary |
|---|---|---|
| ID-14 | identification · `id_14_` | Distinct named ingress declarations registered with native GET handlers. Name and overlapping path rejection and denied tenant. |
| ID-15 | identification · `id_15_` | Domain, path projection, named parameters, universal policy, failure and boot validation. |
| RES-06 | durable_admission · `res_06_` | Local allowlisted objects, missing and traversal rejection, private no-store HTTP response. `serve_asset` admits the exact policy revision after request authorization. The application registers the route behind trusted TLS ingress. |
| RES-07 | durable_admission · `res_07_` | Authenticated URLs tied to disk, host, tenant, object, revision and expiry. No object versioning. |
| RES-13 | durable_admission · `res_13_` | Interleaved native Resend HTTP clients with distinct credentials and senders. An ID-only worker retains its lease after a provider response timeout and suppresses duplicate sends. |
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
| FEAT-05 | domains and durable_admission · `feat_05_` | A physical tenant pivot applies soft deletion, restore and force-delete. The purge tombstone retains the version fence and clears projected fields. Duplicate and stale replay are checked at each transition, and the other tenant's row is unchanged. Deleting separate application business records is the listener's responsibility. |
| FEAT-06 | domains and durable_admission · `feat_06_` | Kind-specific mappings, same global key, revision rejection and a typed queue registration. A custom tenant pivot stores an integer local key, global key, version and public projection. Extra application fields require a listener. |
| FEAT-07 | domains and durable_admission · `feat_07_` | Source identity, action and local ID. Delivery failures record the key and target. Application reconciliation must be idempotent. |
| FEAT-08 | domains · `feat_08_` | Policy denial, tampering, wrong tenant, concurrent single redemption and replay denial. |
| FEAT-09 | domains and durable_admission · `feat_09_` | Session binding, expiry, purge and revocation on the central service. The combined OPS-13 check covers the console. The HTTP actor guard rotates on use and revokes on logout. |
| FEAT-10 | domains · `feat_10_` | Exact registered domain, allowlisted literal path and bounded page query. No forwarded request credentials. |
| FEAT-12 | secrets · `feat_12_` | Dedicated authenticated encryption for named application fields, purpose separation, redacted debug output and previous-key rotation. |

## Recovery and security

Use the application's authoritative policy when accepting a source mutation and again before each delivery. Persist only public projections. Queued delivery commits a registry claim scoped to the resource and destination before applying the projection. Other queued workers cannot apply to that destination until the claim clears. If a job arrives while a claim is held, enqueue the latest version again after settlement. A detach preserves its original version, source and action across later updates. Acknowledge the version returned in the delivery.

Uncertain tenant writes, acknowledgement failures and worker interruption leave the claim for recovery. The failure journal records the failure phase when the registry is available. On both the legacy SQLite and native V5 registries, use `sync_claim` with the current registry observation to inspect the exact claim. Stop all workers, verify the destination and reconcile outstanding resource leases and database receipts before clearing a claim with `review_sync_claim` and a nonzero external evidence reference. The exact claim removal and review journal commit together; neither changes the applied version nor runs a delivery callback. Delivery callbacks must remain idempotent by resource, destination and version. There is no cross-database atomic commit. After rotation, a trusted operator can use `rebind_sync` to reauthorize the existing active local mapping using the current tenant revision.

Use `reconcile_sync` for a fresh authorized read of pending work after settling any queued claim. The application's manual delivery path requires its own serialization. `TenantConnection::apply_projection` uses compare-and-swap writes to a dedicated pivot under durable tenant admission. It accepts identical versions and payloads and rejects stale versions. Retry discovery after contention.

Resend and Reverb retain operation leases when the transport returns an error after send begins. Inspect the receiver or provider and reconcile before resuming an affected tenant revision. Configuration and policy denials settle before sending.

The storage helper takes an application-configured route prefix and derives the HTTPS origin from the tenant's single registered domain. The URL proof binds the supplied safe path, tenant and revision. Shared-host path-mode signing and arbitrary storage origin overrides still need a scope decision. Vite evidence covers public fingerprinted production entries. Live provider acceptance and WebSocket delivery need separate integration evidence if included in sign-off.

Issuance, redemption and administrative revocation must remain central-only. Mount `ActorGuard` after durable tenant admission and authenticated actor verification. Its policy must verify the actor and target independently for every request. The host-only secure cookie rotates on each successful authorization. Parallel requests sharing a cookie compete for one rotation. Call `ActingAs::logout` only from a CSRF-protected action. A lost response may require reauthentication. Do not put bearers in URLs or events. Revocation terminates checks of a session secret. Independently revalidate membership and tenant admission before privileged operations. The specific expired-token CLI binding is documented in [Phase 5B](PHASE_5B.md).
