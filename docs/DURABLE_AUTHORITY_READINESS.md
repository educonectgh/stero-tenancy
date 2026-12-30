# Driver-independent durable authority: review and readiness gates

The seven roadmap increments are sequential review candidates, not seven
production sign-offs. Native V1–V4 are staging stores. The separate
[V5 experiment](NATIVE_CENTRAL_REGISTRY.md#v5-admission-experiment)
binds dedicated tenant databases to each supported central driver in lab tests.
Owner approval covers initial V5 enrollment on one trusted Linux application
host. The generated provider uses native authority after explicit installation.
Do not configure concurrent authorities, rewrite a store marker, promote an
inspection copy or migrate production data.

## Review order

The following gates still apply to broader release. The private pre-release policy
allows explicit refusal of historical stores, pending an inventory of real
consumers and owner agreement on any change to gate 7.

| Step | Candidate scope | Remaining gate |
| --- | --- | --- |
| 1 | Sealed persistence/admission contracts | Compile and regression evidence |
| 2 | Native revision CAS, observers, redacted denial audit | Actual-driver concurrency and rollback evidence |
| 3 | Native V2 private execution/operation leases and V5 single-host worker recovery | Provider-wide fencing and distributed quiescence |
| 4 | Native V3 pending reservation and maintenance | Physical verified provisioning/activation, replenishment/pool/cleanup, one-use exception parity |
| 5 | Native V4 durable receipts and quarantine, V5 offline review of uncertain effects | Distributed worker and resource quiescence |
| 6 | Protected administrative inspection, generated IDs and published migrations | Native runtime/provider integration with independently selected central/tenant engines |
| 7 | Eligible legacy identity-only shadow import | Full existing-state migration, authority transition, rollback and production verification |

### Consolidation evidence · 2026-12-30

The provider has no public registry selector. The compile-fail example
on `TenancyConfig` checks that the V5 constructor remains private.
The [V5 fixture](../src/persistent_registry/native/admission_tests.rs)
also checks conflicting console installation at boot. The
[receipt fixture](../src/persistent_registry/native/receipt_tests.rs)
exercises V4 refusal under V5, central scope, quarantine and recovery
through the shared administrative API. The [published fixture](../installer/tests/support/published.rs)
checks published migrations and reopens the named connection.
These checks do not retire any gate, including full-state transition.

### Recovery evidence · 2026-12-30

The [V5 admission fixture](../src/persistent_registry/native/admission_tests.rs)
extends the [existing process test](../tests/recovery.rs) coverage to native
central stores. A second process attempts recovery while an application
holds the guard. It then writes inside a transaction while the application
reads the committed value. The worker exits before commit. The application
checks rollback and exits after a synthetic file effect with an unresolved
receipt. A separate process reopens the protected store, checks stale lease
counts, maintenance and retirement, reviews outcomes, prunes the interrupted
allocation and reads the committed value through a fresh catalog.

The dropped transaction future, interrupted template personalization and
returned operation error are injected in process. The fixture uses actual
process exits for the worker and application. The earlier protected journal
tests simulate ambiguous central commits. No host crash, SQL server failure,
network partition or distributed lock guarantee follows from these results.
See [supported operation and limits](NATIVE_CENTRAL_REGISTRY.md#v5-offline-recovery).

### Internal runtime evidence · 2026-12-30

The [Phase 3 fixture](PROJECT_STATUS.md#native-application-runtime--2026-12-30)
now exercises the provider, HTTP, queue, worker, command and resource
boundaries against V5. The [runtime notes](NATIVE_CENTRAL_REGISTRY.md#internal-application-runtime)
describe the exercised subset. The historical inventory below predates
these changes. Public boot and distributed quiescence still
require their separate gates.

### Integration inventory after PR #77

| Classification | Existing owner and evidence | Acceptance still required |
| --- | --- | --- |
| Complete, reuse | Typed identity, policy grants and scoped polling in `authority` and `scope`, covered by `tests/foundation.rs` | Keep grant checks at every runtime entry |
| Extend, verify | Dedicated catalogs, operation leases and native admission fixture | Runtime integration, stale worker and recovery tests |
| Integrate | Provisioners, maintenance, native fleet and receipt tests | Bind pending work to physical effects, verify before activation and preserve uncertain outcomes |
| Consolidate | Configured provider, queue, commands and installer consumer tests | One enrolled store across requests, jobs, commands and resources |
| Missing | Distributed quiescence beyond the local protection journal | Review protocol and demonstrate isolation after process and network failures |
| Verify | Shadow import and migration tests | Confirm consumers, rehearse necessary transitions and rollback |
| Remove after verification | Public mode selection in provider and templates | Fresh application boots with explicit enrollment, no authority factory or fallback |

The original preparation workspace lacked Rust and database executables.
Independent local review on 2026-12-29 exercised SQLite, PostgreSQL 18.7,
MySQL 9.7 and MariaDB 12.3 using disposable fixtures. Native registry,
legacy schema upgrade, lease, fleet, receipt and shadow import tests
passed. The import fixture verifies source preservation, refusal of
additional columns after preview, stale snapshots, nonempty targets,
history exclusion and distinct store revisions. Hosted checks were skipped.
The V5 fixture also exercised abrupt worker exit during a tenant write,
SQLite rollback, retained execution and operation leases, and refusal of
replacement admission after rotation. This establishes quarantine across
process exit. It does not establish safe release, machine failure durability,
replica promotion safety or native authority for other resource strategies.
The release hold below still applies.

## Explicit snapshot copy, not cutover

Use only isolated disposable staging copies in independent review.
Initialize a separate empty V4 store with all five reviewed native Laravel
migration templates. Under the same explicit central issuer and the
legacy local exclusive worker guard, call
`target.preview_legacy_import(&source)`. It checks the legacy schema
and refuses leases, receipts (including completed ones), reconciliation,
fleet/pending/pool, maintenance, exemptions, lifecycle history, and
unknown schema objects. No data or credentials are returned; inspect
counts and the length-delimited snapshot fingerprint. Existing source
tables are never deleted, changed or silently dropped from the copy.

`target.import_legacy_staging(&source, &preview)` reacquires the source
exclusive guard and holds its SQLite transaction across the native
target transaction. The source snapshot and target empty state are
rechecked before writing. The target preserves complete canonical IDs,
metadata, status/tombstones, revision numbers, primary and secondary
domains, and verifies the inserted rows and totals before commit.
It keeps its distinct store ID, so source revisions cannot confer
authority in it. No observers are called for historical imports.

There is no distributed atomic commit or authority transfer: the source
may change after the copy. A lost target-commit response may leave a
populated staging database; stop, inspect and reconcile instead of
retrying or deleting anything. The importer refuses every nonempty
target. Empty version upgrades, nonempty native V1–V3 stores and
full legacy data migration with operational state are not implemented.

Run the actual-engine synthetic fixtures with fresh disposable
loopback server databases named `tenancy_native_import` and the isolated
test account in [native verification](NATIVE_CENTRAL_REGISTRY.md#verification):

```sh
cargo test --locked --all-features --lib native_sqlite_legacy_shadow_import
cargo test --locked --all-features --lib native_postgres_legacy_shadow_import -- --ignored
cargo test --locked --all-features --lib native_mysql_legacy_shadow_import -- --ignored
cargo test --locked --all-features --lib native_mariadb_legacy_shadow_import -- --ignored
```

## Release hold

1. Pin each reviewed head and run formatting, strict Clippy, compilation,
   all existing mandatory checks, configured provider and installer
   tests, and the fresh/legacy native fixtures for each actual available
   engine. SQLite, PostgreSQL, MySQL and MariaDB are the supported
   drivers for the pinned framework; SQL Server is not.
2. Prove transaction isolation, marker-lock behavior and cancellation,
   physical central/tenant isolation and privilege boundaries on actual
   engines; verify crash/restart and stale worker fencing with separate
   processes, not only synthetic callback acknowledgement.
3. Extend the existing physical provisioning/fleet and runtime APIs
   without bypassing their registry/lease/receipt controls. Verify every
   supported central/tenant engine pairing and all enabled strategies.
4. Review a distributed worker/resource quiescence protocol. A local
   filesystem lock or elapsed time alone cannot release uncertain remote
   effects. Preserve reconciliation history and exact receipt semantics.
5. Design and rehearse migration of **all** existing operational state
   under an exclusive deployment-wide freeze, validating source and
   destination, backup, rollback, one-authority cutover and stale-client
   refusal. Review that plan separately with the owner.

Until these gates pass, public NativeDurable activation must remain unavailable. No hosted CI was requested, no production access, deployment,
migration or cutover is authorized by this roadmap.
