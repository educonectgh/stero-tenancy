# ADR-007 — Driver-independent durable registry contracts

**Status:** Approved for fresh single-host installations on 2026-12-30.

The application runs `migrate --database central` and then `tenancy:install`.
The latter provides explicit enrollment consent under the existing operator
and lock checks. Startup only opens the protected registry. For rollback,
stop workers and preserve the database and protection directory as a pair.
Revert the application and package together before accepting traffic.
Never let an older authority serve an enrolled database. Transition of an
existing installation requires separate approval.

**2026-12-30 verification scope.** Initial enrollment targets fresh stores
on one trusted Linux application host. All processes must share the same
local protection directory and worker lock. The database server may be
remote. Network filesystems, independent application hosts and promotion
of a staging copy are outside this scope. Preserve historical stores for
inspection. Never use an identity snapshot as authority for live work.
The sixth Laravel migration publishes the existing replay and synchronization
schema without changing the first five migration identities.

**Owner decision, 2026-12-30.** The final installer and provider will use
one native authority. This supersedes any expectation that host-owned
authority, staging or registry generation will remain application choices.
Reuse the existing scopes, policy boundaries, catalogs, provisioning and
worker integrations. Keep staging inspection and enrollment administrative.
Remove redundant paths together with validated activation after equivalent
coverage and final approval. Explicit initialization and protected enrollment
remain mandatory. No upgrade, data transfer or recovery release is implicit.
The owner must agree before retiring any transition gate.

**Phase 5 implementation, 2026-12-30.** Application configuration no
longer selects a registry. V4 inspection runs separately under an explicit
central grant. The two `StoreFormat` operations require an exact marker
and share the existing checks, audit and journal. V4 shadow imports remain
ineligible for V5 admission. Reverting this API change requires reverting
the calling code together with the package. It requires no SQL rewrite,
journal replacement or migration ledger change.

The public SQLite authority still owns operational state and recovery
that the identity-only importer cannot transfer. Keep its runtime and
the internal V5 binding separate until approved activation. Both use
one report inventory and runtime builder. A standalone console can use
that inventory without registering application models.

**Base:** [PR #59](https://github.com/educonectgh/rust-tenancy-lab/pull/59),
[PR #60](https://github.com/educonectgh/rust-tenancy-lab/pull/60),
[ADR-003](0003-durable-central-registry.md),
[ADR-004](0004-durable-admission-and-drain.md),
[ADR-005](0005-offline-reconciliation.md), [SPEC](../../SPEC.md).

**Trace:** TEN-01/03/04/05/07, CTX-02/03, SEC-02/05/11/12; no new sign-off.

## Original step 1 decision

The native central registry implements central identity and domain CRUD
on the four engines available through Laravel Rust 0.7.0: SQLite,
PostgreSQL, MySQL and MariaDB. The older SQLite registry also implements
durable admission, provisioning and recovery. A successful identity
lookup or revision check alone is not execution authority.

Introduce a sealed, asynchronous `CentralRegistry` extension of
`TenantRegistry` for centrally authorized record observation, allocation,
generation, revision CAS, retirement and domain ownership. Its two
package-managed implementations delegate to existing transactions and
preserve error propagation, issuer binding, store-bound revisions, and
tombstones. The native adapter covers all four native drivers without
changing their existing schema. Application-defined lookup adapters
remain supported through the original `TenantRegistry` interface.

Keep admission in a separate crate-private `AdmissionStore` capability
with no default implementations. Only the legacy SQLite adapter
implements its atomic execution/operation lease, scoped verification and
settlement primitives. All existing durable execution entry points
continue to bind the exact SQLite registry and issuer; the explicit
interface calls delegate to the same implementation. The opaque lease
remains inaccessible to applications. Neither a native registry nor an
application lookup adapter can be supplied as a substitute admission
backend. Lifecycle hooks, audit, maintenance, provisioning and receipts
are not yet common capabilities.

Do not select a backend, change migrations, copy data, reconfigure the
provider, or create a second authority in this step. An application must
not use an independent native staging registry to authorize tenants
managed by its existing durable registry. There is no silent fallback.

## Alternatives and trade-offs

One broad trait with default no-op leases could let identity storage be
mistaken for protected admission, violating the existing drain/recovery
contract. A dynamic store switch at bootstrap before native admission
exists would introduce two competing authority sources. Keep capabilities
separate, with compile-time boundaries and the existing SQLite behavior,
until real native operations can replace them. This intentionally leaves
the durable runtime concrete for now and does not claim driver-independent
admission.

## Review and evidence

The [shared fixture](../../tests/support/registry_contract.rs) exercises
two handles to one synthetic store: denial outside central scope, typed
identities, collision retries, canonical listing, revision CAS, domain
normalization/transfer, atomic conflict rollback, concurrent mutation
and retained tombstones. The legacy SQLite test also reopens the store
and checks drain counters. The native fixtures retain their existing
schema initialization, target and cross-store tests. A compile-fail
doctest rejects passing the native registry to the existing authority
constructor.

Run from the full repository checkout:

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --test persistent_registry
cargo test --locked --test durable_admission
cargo test --locked --test recovery
cargo test --locked --all-features --test native_registry
cargo test --locked --all-features --doc
cargo test --locked --no-default-features --test provider
```

Execute the server-specific fresh and legacy migration fixtures against
the actual isolated PostgreSQL, MySQL and MariaDB engines using the
[native registry verification instructions](../NATIVE_CENTRAL_REGISTRY.md#verification).
Use disposable test databases only. No test pass is implied by the source
or fixture additions. The full driver and existing phase regression gates
must pass before approval; do not weaken mandatory checks.

## Step 2 review (2026-12-29)

Both registry handles now support per-handle lifecycle observers. A
proposed mutation may roll back. Only the transaction's after-commit
callback reports committed changes. Neither stage grants authority.
Domain integrity checks run even when no observer is registered.
The native fixture covers malformed alias ordering on all four engines.
No schema or authority switch is required for this increment.

## Step 3 review (2026-12-29)

Explicit V2 stores implement private lease operations. V1 remains
separate. Both SQLite and native lease tokens retain the issuing tenant
snapshot in memory. Reading, acquiring a child or settling requires
that original scope to be current, even when another issuer observes
the same store, tenant and revision. Losing this scope leaves the
lease for reconciliation. No token can be reconstructed from a drain
report. The public runtime still binds to the legacy SQLite registry.

## Steps 4 and 5 (2026-12-29)

V3 keeps cancelled reservations as tombstones. Maintenance changes
rotate revisions under the same marker used for admission. V4 adds
receipt quarantine. Successful historical operations can be inspected
after rotation. Deletion requires a retired tenant and unresolved work
prevents revision changes. Future receipts and contradictory lifecycle
history fail closed. Only a trusted adapter can acknowledge an effect.
The SQLite process guard cannot demonstrate that remote workers have
stopped, so no native administrative release is available.

## Follow-up after #68 (2026-12-29)

V4 accepts identity-only shadow imports. Giving it runtime authority
would allow a staging copy to serve the same tenant as the source.
Reserve a distinct V5 marker only for empty, explicitly initialized
stores. Reuse the five existing migration templates. No earlier version
can be adopted or upgraded. The V4 importer rejects V5.

The single-use grant and lexical execution scope retain one exact
registry handle. A private enum dispatches lease operations to the two
sealed implementations. Each guarded database operation requires that
handle and its observed revision. Native admission supports dedicated
SQLite tenant files in the experiment. Legacy-only resources require
the SQLite variant before access, including checkpoint, offline
maintenance and provisioning. Provider mode remains fail-closed.

The four local central-driver fixtures verify the same scope and
resource boundaries, including an abrupt process exit with an open
transaction. Replacement work remains blocked even when SQLite rolled
back the write. The cost is loss of availability until a separately
reviewed recovery protocol can prove remote quiescence and outcomes.

## V5 provisioning follow-up (2026-12-30)

Keep the pending row as the allocation history. Before publication there
is no tenant revision to own a database receipt. Each physical step first
commits an exclusive pending revision. Publication commits the tenant row
and allocation state together. A returned failure allows ownership-checked
cleanup. Loss of the worker leaves the stage reserved for investigation.
After publication use existing tenant revisions, drain checks and operation
receipts. This preserves the separation between V3 staging and V5 authority
without changing the schema or enabling provider boot.

## Internal application integration (2026-12-30)

Use the existing registry handle in durable execution, queue replay,
commands and scoped resources. Only a verified V5 admission can supply
the internal native issuer. Sharing a store identifier does not make
independently opened handles interchangeable. The provider must preserve
the issuer when constructing the configured catalog, including on a
Laravel singleton task. Keep legacy-specific administration and staging
outside this path. Public activation remains gated.

## Roadmap increments (in dependency order)

2. Tenant lifecycle, revision CAS and authority.
3. Durable leases, concurrent execution and stale-worker fencing.
4. Provisioning, fleet and pending tenants.
5. Durable receipts, crash recovery and reconciliation.
6. Configuration-driven provider integration with independent central
   and tenant adapter selection.
7. Explicit safe migration of existing registry data and production
   readiness verification on all actual supported engines.

Each increment requires its own review. SQL Server is not supported by
the pinned framework. No automatic activation, cutover or data migration
is authorized here.
