# Phase 5A lifecycle lab

## Owner sign-off

On 28 December 2026, the project owner signed off the eight Phase 5A requirements below and authorized merging PR #37. The approved lab uses Laravel Rust 0.7.0, one Linux host, a local SQLite registry, one private SQLite file per tenant and the Phase 4 local disk. The approval covers the documented recovery and retention limits. Other provisioning strategies require their own integration evidence, and production use requires a separate owner decision.

All 37 CI jobs passed on the reviewed implementation, `7cbf28cd4b4f38b62d8d78701e85ce7750af75a9`. [PR #37](https://github.com/educonectgh/rust-tenancy-lab/pull/37) · [Phase 5A CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52213776924) · [Phase 4 CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52213776967) · [Package CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52213776958)

## Bootstrap and signup

1. Upgrade all durable workers before enabling lifecycle controls. Older workers cannot enforce maintenance. In trusted central scope call `SqliteRegistry::install_lifecycle` on an existing v4 registry. This adds tables and triggers without enabling refill. Use durable grants and catalogs for all protected work.
2. Create separate, stable, private directories for databases and storage. Construct `Disk` and `SqliteFiles` with the same registry handle. Implement `SqliteTemplate` for transactional migration and default seeding, then customer personalization. Use a new version and pool name for schema changes. Keep metadata free of credentials and authorize the allowed overrides in application policy.
3. Open a named `Pool` for each plan, region and strategy. Workers must agree on the backend, physical placement, defaults, thresholds, lifetime, concurrency and fallback. The binding rejects drift. Setting minimum and target to zero with `Fallback::Provision` enables only on-demand provisioning.
4. Call `prepare` for one allocation or `replenish` to refill below minimum toward target. For automatic refill register `pool.schedule(schedule, issuer)` during Laravel application configuration and run the native scheduler each minute. The callback drains a bounded batch of queued requests before refill. Database reservations enforce capacity across workers. Expired items stop matching immediately and require separate cleanup.
5. After the application authorizes signup and verifies any domain, call `claim` with a stable request ID, external name and approved metadata. It takes the oldest eligible slot. Choose fresh provisioning, rejection, bounded waiting or queued fresh provisioning when empty. At concurrency capacity, provision and reject return an error, wait polls and queue persists the assignment. `create_with_id` requests a fresh immutable ID. External names and request IDs are registry-wide and case sensitive.
6. Only `Claim::Active` publishes a registry row and domain. Activate the local issuer for that exact typed ID, apply policy and obtain a durable grant. Use `catalog` to open the durable SQLite mapping. A pending result means retry the same request later. `rename` changes the external lookup name while retaining the internal resource mapping. Lookups alone confer no authority.

## Failure and recovery

Reservation and activation are separate registry transactions. Between them the application adapter works on an isolated identity. SQLite commits the ownership marker before running the seed transaction, so a failed seed can be retried or pruned. An interruption during initial file creation before the marker commits requires offline verification. A failed customer assignment stays reserved to its original request and fingerprint. Replay with the same payload resumes setup. A committed SQLite personalization marker prevents repeated writes. Never return a personalized slot to the available pool.

Stop workers and check external effects before calling `recover_interrupted` for a stranded preparation, claim or purge. Supply the exact allocation version and a positive external review reference. Resume failed preparation, replay the original signup or retry blocked deletion as appropriate. A timeout alone never frees a reservation. Database and filesystem actions cannot commit atomically with the registry. Inspect ambiguous effects, damaged markers and leftover sidecars offline. Do not replace ownership markers to force cleanup.

Use `pending` and `pending_count` with an inclusive Unix millisecond cutoff. `migration_targets(false)` returns active pool identities. Explicit inclusion adds ready, unexpired identities. Take an offline maintenance window and recheck targets before DDL. Fleet CLI and parallel migration orchestration belong to Phase 5B.

## Access and retention

- Maintenance increments the durable revision. Existing work must drain. An authorized operator can issue a random, single-use exception for at most one hour. The registry stores only a SHA-256 digest. Consumption and execution admission share one transaction. Send the secret over TLS in one `x-tenancy-bypass` header on routes that opt in. Redact it from logs. Normal membership remains required. The middleware removes the header before the handler. Authorized maintenance responses and bypass denials default to HTTP 503, with `conceal_maintenance` available for 404.
- Retire through `SqliteRegistry::retire`. This revokes admission and domains and retains the data. Revoke local authority separately. Keep link directories private and outside the web root. The disk verifies descriptor-relative paths, owner markers and exact relative targets. Links never grant access. A durable link intent allows the next link operation or purge to reconcile a filesystem change if the journal write was interrupted.
- For permanent removal preview the exact retired revision, stop all workers, close catalogs and confirm with `purge_retired` from an offline process. The worker lock, leases and unresolved database events fence deletion. Confirmed cleanup removes the owned link, database and objects. A private receipt preserves ownership until the empty directory is removed. Leave the receipt in place for interrupted cleanup. Failure leaves a blocked allocation for retry. Use `prune` with preview and explicit confirmation for unassigned ready, failed or blocked slots only. Keep private directory ancestry stable, exclude outside writers and never share database paths or restore a different store over the live roots.
- Internal identity tombstones, registry metadata, request fingerprints and journal entries remain for audit and replay protection. Physical cleanup covers the configured database and disk. Applications own retention of backups, other stores and any separately issued credentials. Read `lifecycle_events` in sequence pages of up to 256, checkpointing after idempotent handling. Events describe committed lifecycle transitions. Partial physical failure requires reconciliation.

## Evidence by requirement

Run `cargo test --locked --test phase5a`. Each [coverage check](../scripts/required-tests.txt) verifies a nonempty filter in the [integration suite](../tests/phase5a.rs).

| Requirement | Filter | Exercised behavior |
|---|---|---|
| TEN-11 | `ten_11_` | Native scheduling, isolated pools, defaults, failed seed retry, pending admission denial, active catalog and rename |
| TEN-12 | `ten_12_` | Two registry connections race for one allocation, fallback, replay, failed claim retry and empty policies |
| TEN-13 | `ten_13_` | Inclusive age boundary, counts, active exclusion, migration selection and confirmed pruning after both successful and failed preparation |
| TEN-14 | `ten_14_` | Revision, expiry, replay, isolation and maintenance events |
| TEN-15 | `ten_15_` | Live worker exclusion, retirement, partial deletion, receipt recovery, tombstone and unrelated database |
| CTX-12 | `ctx_12_` | Ordered journal, failed setup, duplicate suppression and reconciliation after link journal rollback |
| RES-08 | `res_08_` | Target substitution, sibling isolation and repeated unlink |
| FEAT-11 | `feat_11_` | Native HTTP authorization, tenant isolation, default and concealed maintenance responses, disabled and expired bypass, and replay |
