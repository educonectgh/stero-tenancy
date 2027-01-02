# Project status

## Installed migration fleet

Issue #102 connects dedicated migration previews to application configuration.
The [installer fixture](../installer/tests/support/consumer.rs) supplies operator
grants and allocations through the generated config, exercises denied and
authorized previews, and checks for unexpected writes. The guarded welcome
route uses the application's membership policy on a dedicated listener.
The pinned Laravel Rust 0.7.0 scaffold passed on a disposable PostgreSQL
18.7 server, including restricted-writer preflight, explicit enrollment,
source reinstall, authorized and denied preview, and tenant host isolation.
See the [application guide](../installer/src/guide.rs) for setup and recovery.

## Standalone tenant commands

PR #97 forwards project commands through the application's locked Cargo run.
Bare `tenancy:install` publishes source files. Use `tenancy:install --app`
for authorized registry setup. The standalone SQLite fixture covers
successful setup, denied migration and partial fleet failure.
See [tenant commands](TENANT_COMMANDS.md).

## PR #82 follow-up · 2027-01-01

The guarded typed tenant cache replaces the native Laravel cache-driver
registration. Laravel Rust 0.7.0 can return memoized hits or misses before
calling a custom store, so native tenant-cache registration is withheld until
the framework exposes a per-access authorization hook. The guarded adapter
still uses the existing revision-bound storage, JSON values, atomic writes
and owner-checked locks. See the [integration guide](LARAVEL_INTEGRATIONS.md#f02--cache)
for the application API change.

Native V5 and legacy SQLite now expose the same exact-claim recovery API.
Recovery requires central authority, a current registry observation, stopped
workers, settled leases and receipts, and evidence of independent destination
review. It does not acknowledge or replay effects. The native admission
fixture leaves actual claims across process exit, verifies the recovery
fences for two destinations, and resumes an active mapping under fresh policy.

The 109 focused SQLite tests and guarded-cache compile-fail doctest passed.
Native admission/recovery passed on disposable loopback PostgreSQL 18.7,
MySQL 9.7.4, and MariaDB 12.3.4, each with matching physical tenant databases.
These combined fixtures still use SQLite for auxiliary resources; server-only
resource coverage belongs to the independent PR #83. Container-based Full
verification remains manual; publication remains disabled.

## Server-only runtime acceptance · 2027-01-01

After #82, the [R01–R08 runtime checks](../tests/README.md#server-only-runtime-acceptance)
passed separately with PostgreSQL 18.7, MySQL 9.7.4 and MariaDB 12.3.4 on
Rust 1.100.1. Each build excluded SQLite and the other server driver.
The runs used disposable local binaries with the runner's SQL and Cargo
checks. The Podman startup and cleanup path was unavailable here. The
SQLite library, domains and durable admission suites passed 108 tests.

Cache and sessions used process memory. Private files used temporary Unix
directories. Laravel's database queue used the selected server. Guarded
ID jobs used a test broker with durable server receipts. The installed
queue still requires SQLite. The installer still enables it when that
transport is selected.

## Laravel Rust testing helper · #94

The opt-in [testing feature](TESTING.md) supplies private SQLite applications
with explicit central and tenant migrations. Eighteen focused tests cover scope
restoration, connection guards, authentication, refresh and failed setup.
The fluent request helper preserves the original teacher while selecting
a destination school. Tests verify both directions with matching user
and student IDs, including a route without a membership check.
Four HTTP integration tests exercise hostname resolution, password login,
session cookies and personal access tokens with matching IDs. Credential
replay across the two hosts returned 401. Logout and revocation at one
school preserved the other school's access.
A test borrows its fixture with `RefreshTenancy::test`. Laravel runs the
guarded fixture migrations before application boot callbacks while preserving
the application base path. Tests verify rollback, recovery after cancellation
and panic, a clean retry after interrupted pooled provisioning, and rejection
of credentials from the previous test. The pooled benchmark passed 1,000
cases in 13.34 seconds with 14 schema builds. The separate cold compile
took 315.93 seconds. See [benchmark results](TESTING.md#measuring-1000-cases)
for the host, build settings and fresh run.
Server-specific acceptance remains separate.

## Resource synchronization events · 2027-01-01

The [event guide](EVENTS.md#resource-synchronization) covers all seven
synchronization event types, bringing the public event count to 55. The
five additions report committed attach, detach, soft delete, force delete
and restore, plus deletion observations at the origin and after destination
acknowledgment. The shared projection path serves both registries and uses
Laravel Rust 0.7.0 post-commit dispatch. It keeps the existing two events,
journal, revision fences, claims and projection callback contract.

SQLite fixtures cover payloads, authorization denial, stale revisions,
deferred commit failure, manual acknowledgment, queued purge settlement,
listener failure and duplicate delivery. The [native admission fixture](../src/persistent_registry/native/admission_tests.rs)
also passed on disposable PostgreSQL 18.7, MySQL 9.7.4.1 and MariaDB 12.3.4
with Rust 1.100.1. Each server run verified all five event types and their
payloads through detach, reattach, soft deletion, restoration and purge.
The server runs checked destination deletion through manual acknowledgment
and Laravel queue delivery. For queued soft deletion and purge, an independent
registry connection observed the claim during the apply callback. Inside the
deletion listener, the claim was gone and the link held the acknowledged
version. Fresh jobs replaying both versions reached the sync policy without
reapplying either deletion or emitting a duplicate event. Repeated manual
acknowledgments also emitted no duplicate events. The queue transport was SQLite.
The focused runs used `cargo test --offline --locked --features postgres,mysql --lib <filter> -- --ignored`
with `native_postgres_admission`, `native_mysql_admission` and
`native_mariadb_admission`.

## F01–F07 Laravel integrations · 2027-01-01

The [integration guide](LARAVEL_INTEGRATIONS.md) covers the opt-in Laravel
Rust 0.7.0 APIs. At PR #82 the event guide covered 50 events. The
native V5 registry and legacy SQLite registry share the projection operations.
Existing storage formats, receipt settlement and recovery requirements remain.

Focused local tests ran with SQLite and disposable PostgreSQL, MySQL and
MariaDB servers. Each engine exercised durable admission, guarded workers,
cache isolation, session replay and revocation, private storage, tenant URLs,
sync notifications, Fleet and receipts. The server tests also ran migrations
against matching physical tenant engines. The combined fixture uses SQLite
for auxiliary resource and queue storage. HTTP multipart, request guard and
native workflow callback tests use SQLite. No production or distributed
deployment evidence is implied.

## D01–D10 database and Fleet events · 2027-01-01

At D10 the [event guide](EVENTS.md) covered 48 events. The provider stubs for
[Stancl v3.10.1](https://github.com/archtechx/tenancy/blob/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526/assets/TenancyServiceProvider.stub.php)
and [pinned v4](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/assets/TenancyServiceProvider.stub.php)
both list five database completions. The v4 stub also lists two maintenance
notifications and eight pending tenant and storage link events. Stero adds
five vetoable database proposals using Laravel Rust 0.7.0. Existing down
steps can report rollback. The native file migrator remains forward-only.

Fleet activation publishes the tenant and normalized domain together.
Typed adapters confirm changes after successful settlement. Raw application
futures retain their existing receipt contract. Notifications are best
effort. Recovery still relies on the protected registry, receipts and
resource journals.

Focused Rust 1.100.1 tests exercised SQLite and disposable PostgreSQL,
MySQL and MariaDB servers. Coverage includes native registry receipts,
maintenance, admission, pending publication and physical tenant migrations.
The [SQLite pool tests](../tests/phase5a.rs) cover domain veto and retry,
replay, link cleanup and listener failures. [Batch tests](../tests/durable_admission/phase5b.rs)
cover skipped, failed and completed targets and cancellation with pending
receipts. Full verification and release approval remain separate.

PR #81 review regressions cover recovery of a pending migration without
duplicating creation history, retry after a native tenant veto and cleanup
of an absent database. The Fleet removal permit records physical deletion
separately from successful receipt settlement. Interrupted work retains
the existing recovery requirements.

The follow-up moves Fleet activation and native claim migration proposals
ahead of physical work, matches link recovery notifications to persisted
intents, and reports batch vetoes per target at either batch size. The
native claim veto and retry passed on a disposable PostgreSQL 18.7 fixture
with Rust 1.100.1.

## Stero Tenancy 0.1.0-alpha.1 preparation · 2026-12-31

One private `stero-tenancy` package provides the library (`stero_tenancy`)
and the CLI (enable `--features installer`). Both use the same lockfile,
templates and `MIT OR Apache-2.0` license. Cargo publication remains disabled.
Existing queue identifiers, schema locks and migration fingerprints are unchanged.

The [SQLite quick start](../README.md#quick-start-with-sqlite) was exercised
locally with a disposable Laravel Rust 0.7.0 host. The CLI generated the
integration, the app listed the commands, six central migrations ran, and
`tenancy:install` succeeded twice. This check ends at an empty registry.
Local all-feature rustdoc passed with warnings denied. Hosted docs.rs
and crates.io installation remain unverified.

The trimmed local archive contains the library, installer, templates, two
application examples and the native registry unit-test helper. Rust 1.99.0
passed `cargo check --locked --all-features --all-targets` on the extracted
archive. The packaged API docs built locally with all features and warnings
denied. A fresh Laravel Rust 0.7.0 app using the extracted library and CLI
listed `tenancy:install` and `tenancy:migrate` after generation.
Repository and homepage metadata await confirmed public URLs.

On 2027-01-01, a local Alpha 1 archive from `df31ee1` plus the pending
native recovery change passed the locked all-feature, all-target check on
Rust 1.99.0. The installer suite's SQLite `consumer::laravel_scaffold` test
passed on Rust 1.100.1 against both the checkout and the extracted package,
with the test harness supplied separately for the archive run. The pinned
Laravel Rust 0.7.0 scaffold enrolled two tenants, returned the authorized
tenant's report and rejected the same operation for the other tenant.
The focused `native_sqlite_admission` recovery test also passed on Rust
1.100.1. Full verification still requires a committed candidate and working
rootless Podman.

### Interactive installer

The `stero-tenancy` binary uses the root package, lockfile and shared templates.
Guided and Quick setup use Laravel Rust console prompts. The installer derives
its compatibility target from the pinned Cargo dependency and its feedback
link from Cargo repository metadata. Installation can resume after partial
publication and preserves application edits on reinstall.

Selected resources initialize independently after protected enrollment.
Retention scheduling can retry against the same retired revision. The
application supplies an idempotent scheduler, restricted service inputs and
its own authorization. See the [installer guide](../installer/README.md).

### E01 native event foundation

The public [`events::TenantCreated`](../src/events.rs) type carries a tenant
identity and revision. The [E01 integration tests](../tests/events.rs) exercise
Laravel Rust 0.7.0 dispatch through two ordered listeners. A listener failure
reaches the caller and stops delivery. Both tests passed on Rust 1.100.1
with the default features and with all database drivers disabled.

### E02–E03 native tenant and domain events

The [public events module](../src/events.rs) exposes 16 Laravel Rust 0.7.0
lifecycle definitions for tenant and domain creation, saving, updating and
deletion.
On Rust 1.100.1, the [event tests](../tests/events.rs) passed with default
features and with all database drivers disabled. They covered typed domain
ownership transitions and, with SQLite, immediate delivery of before events
and commit or rollback handling of after events. The registry lifecycle
regression test and strict Clippy for the event tests passed.

### E04–E05 tenant creation dispatch

Both registries dispatch `SavingTenant` and `CreatingTenant` after
authorization, then `TenantCreated` and `TenantSaved` after commit. All four
carry the actual tenant ID and revision 1. Before-listener failures abort
creation. Laravel reports after-listener failures and creation still returns
success. Standalone callers retain the registry observers.

On Rust 1.100.1, the event tests passed for both SQLite registry
implementations, including committed visibility, listener rejection,
duplicate IDs, failed commits, generated IDs and standalone creation.
The persistent registry, lifecycle and native SQLite registry tests,
strict Clippy for the library and event tests, and `git diff --check` passed.

### E06–E07 tenant mutation dispatch

Both registries dispatch `SavingTenant` and `UpdatingTenant` before a
metadata update, then `TenantUpdated` and `TenantSaved` after commit.
Rotation pairs `RotatingTenant` with `TenantRotated`, and retirement pairs
`RetiringTenant` with `TenantRetired`. Before listeners receive the
proposed revision and can abort the mutation. After listeners receive the
persisted revision, and Laravel reports their failures after commit.
Standalone observers remain available. Native after-event delivery follows
journal confirmation and release of the protection lock.

### Tenant logical deletion events

Both registries dispatch `DeletingTenant` after `RetiringTenant` and
`TenantDeleted` after the committed `TenantRetired` notification.
A `DeletingTenant` listener can reject retirement before the registry
writes the tombstone or removes domain bindings. `TenantDeleted` carries
the persisted tombstone revision. Physical resource cleanup is separate.
The events suite passed all 10 tests on Rust 1.100.1. The standalone and
native SQLite tests cover listener rejection, commit failure and delivery
after commit. [Regression tests](../tests/events.rs)

### E08–E09 domain mutation dispatch

Both registries use the same normalized domain diff for observers and
Laravel events. Creation delivers `SavingDomain` and `CreatingDomain`
before commit, then `DomainCreated` and `DomainSaved`. Updates deliver
`SavingDomain` and `UpdatingDomain` before commit, then `DomainUpdated`
and `DomainSaved`. A transfer produces one update with both owners, and
each other primary-status change produces its own update. Removal,
including tenant retirement, pairs `DeletingDomain` with `DomainDeleted`.
Unchanged domains emit no events.

Before-listener rejection rolls back the full transaction. After events
require a successful commit and, for the native registry, journal
confirmation and protection lock release. Laravel reports after-listener
failures while the registry returns the committed result. Standalone
observers continue to receive the domain diff.

On Rust 1.100.1, the shared event tests passed for both SQLite registry
implementations, including stale revisions, failed commits and observer
delivery. The domain, lifecycle and native SQLite registry regression
tests, strict Clippy, affected Rust formatting and `git diff --check`
also passed.

### E12–E13 tenant execution dispatch

An authorized pipeline in a Laravel Rust 0.7.0 application dispatches
`InitializingTenancy`, `TenancyInitialized` and `BootstrappingTenancy`,
then `TenancyBootstrapped` after activation succeeds and before the handler
runs. Each event carries the active tenant ID and runs immediately even
inside a transaction. The pipeline rechecks freshness after each dispatch.
Listener rejection or lost freshness prevents the handler and uses the
existing reverse-order cleanup. Standalone pipelines continue to use
synchronous observers. This increment defined the four ending and
restoration event types.

At this increment, dispatch covered configured HTTP ingress, guarded
jobs and queued projection delivery when a pipeline was configured.

On Rust 1.100.1, the bootstrap suite passed 4 tests and the events suite
passed 10 tests with default features and 3 with no default features.
Strict Clippy for the library and both test targets, affected Rust
formatting and `git diff --check` passed.

### E14–E15 execution teardown and direct dispatch

Authorized local and durable tenant executions dispatch initialization
events at scope entry. Durable initialization waits for lease acquisition.
Only pipelines dispatch bootstrap events. Ending and any central
reversion notification precede resource cleanup. The central after-event
requires a restored central parent, and `TenancyEnded` runs after the
tenant scope exits and durable lease settlement has been attempted.
Unscoped callers and same-tenant nesting do not report central restoration.

Teardown listener errors preserve the execution result and allow cleanup
and lease settlement to continue. Cancellation and panic retain
synchronous pipeline cleanup without asynchronous delivery guarantees.
Standalone execution continues without Laravel listeners.

### E16 event documentation and examples

At E16 the developer guide documented 28 public events, their payloads and
dispatch order, listener failure behavior, and registration with Laravel
Rust. The Fleet domain activation gap identified at E16 is addressed in
D01–D10 above. [Events guide](EVENTS.md)

On Rust 1.100.1, the registration doctest passed once with default features
and once with no default features. All 10 event integration tests passed.
[Registration doctest](../src/events.rs) · [Integration tests](../tests/events.rs)

### R09 independent server builds · 2026-12-31

Isolated `postgres` and `mysql` builds resolve their selected driver and
leave the package's SQLite feature inactive. Rust 1.100.1 compiled generated
applications, including all six central migrations and public calls for
native registry enrollment, durable admission, configured provider setup and
dedicated tenant catalogs. SQLite admission and configured-run regression
tests passed. R09 verification covers server builds and API availability.

Before release, identify and review the latest PR, recheck the crate name,
confirm repository visibility, review security gates and run Full verification.
The preview scope remains fresh installations on one trusted Linux host.

### Focused security and dependency review · 2026-12-31

Reviewed the uncommitted alpha candidate based on `5411ca3`. The packaged
and checkout lockfiles matched (SHA-256
`0e3d955ac03c4946c2f415a44358c70a1cb11a74c5dc1e2cb7a5b4d1aeba3723`).

- Compared the 432 locked registry dependencies and 365 in the disposable
  SQLite consumer against [RustSec snapshot 3231c62](https://github.com/RustSec/advisory-db/tree/3231c6234257742c4c9db43aa07cf9eaad7f9279).
  A local SemVer comparison of active advisories against patched and
  unaffected ranges found no matches. The consumer resolved 13 versions
  absent from the package lock. Recheck both graphs before release.
- All package checksums matched the cached crates.io index. No cached entry
  was marked yanked. Laravel Rust HTTP 0.7.0 brings in `multer 4.0.0-rc.1`
  by default. Track this prerelease with framework updates.
- All locked dependencies declared licenses with permissive options.
  Binary distributors should review combined notice requirements, including
  `aws-lc-sys` and `ring`, and the CDLA terms for bundled root certificates.
- Reviewed scope entry, central enrollment, configured command permissions,
  database overlap checks and installer file handling. 146 focused checks
  passed across authority, bootstrap, configured installation and execution,
  database isolation, durable admission, foundation, HTTP tenancy, recovery,
  safety and installer rejection cases. Five transport tests needed a rerun
  with loopback listeners permitted.

No release blocker was identified within this scope. The host must restrict
management access and authorize each tenant operation. This review did not
repeat the external database and Redis matrix, perform an independent audit
or clear the [release hold](DURABLE_AUTHORITY_READINESS.md#release-hold).

### Alpha security gates · 2026-12-31

The [worker guard review](DURABLE_AUTHORITY_READINESS.md#alpha-scope-and-recovery-review--2026-12-31)
found a repeat registration could accept a replacement file while retaining
the old lock. The regression failed before the fix and passed afterward.
The working tree based on `5411ca3` passed the following local checks.

- Formatting, strict all-feature Clippy across all targets, doctests, SQLite
  admission, provider, installation and separate-process recovery tests.
- The [native matrix](../tests/support/native_admission.sh) exercised all
  16 dedicated central and tenant pairs across SQLite, PostgreSQL, MySQL and
  MariaDB, including the shared PostgreSQL cases. The server registry,
  legacy, lease, fleet, receipt, import and published migration fixtures
  were repeated after the guard change.
- Standard installer and SQLite scaffold checks, Redis worker checks,
  PostgreSQL isolation, replication and TLS, and MySQL and MariaDB isolation
  and replication checks passed on disposable local fixtures.

These are targeted checks of the uncommitted candidate. The final pinned
Full run and last PR review remain pending. The single-host checks do not
establish distributed quiescence or a safe existing-state migration.
Neither is authorized for this alpha.

## Native implementation Phase 7 · 2026-12-30

**GO for fresh installations on one trusted Linux application host.** The
generated provider uses protected V5 admission. Run `migrate --database central`
then `tenancy:install` as the authorized operator. The six published
migrations retain the earlier identities and add runtime queue and sync
tables. Boot does not enroll a store. Repeat installation validates the
registry and protection state. Preserve both after interruption and follow
[offline recovery](NATIVE_CENTRAL_REGISTRY.md#v5-offline-recovery).

Local evidence combines the [dedicated and shared matrix](../tests/support/native_admission.sh)
(16 dedicated pairs and both shared PostgreSQL strategies across four central
engines) with [fresh applications](../installer/tests/support/consumer.rs)
on SQLite, PostgreSQL, MySQL and MariaDB. The SQLite [application exercise](../installer/tests/support/application.rs)
covers HTTP and queue isolation. Local CI passed on Rust 1.99.0 and 1.100.1,
with PostgreSQL, MySQL, MariaDB and Redis service tests. Existing installations,
multi-host operation, production deployment and publication remain outside
this decision. Preserve the prior database and protection evidence together.
Do not serve an enrolled store with older workers.

## Native implementation Phase 6 · 2026-12-30

The [generated configuration](TENANCY_CONFIG.md) uses one UUID model binding,
Laravel's central connection and opt-in operator settings. Identification
requires a matching gateway without a second named selection. The public
application integration remains transitional. Automatic durable activation
is disabled. No schema, migration identity or initialization procedure changed.

Local evidence includes the [fresh Laravel Rust 0.7.0 application](../installer/tests/support/consumer.rs)
with two synthetic schools, repeated central and tenant migration, report
isolation and denied access. The [published migration fixture](../installer/tests/support/published.rs)
separately checks explicit initialization and reopening. The [provider
tests](../tests/configured_run.rs) reject conflicting operators and missing
middleware. These checks refine installation and configuration evidence
without changing earlier parity sign-offs.

## Phase 5 consolidation · 2026-12-30

Application boot no longer exposes authority modes or opens a staging
store. [Report settings](TENANCY_CONFIG.md#authority-and-report-bindings)
now group paths, typed server connections and permissions. Both console
and application providers use the same report runtime. The public
application authority and standalone console remain available while
V5 activation is private. Earlier entries describe their original builds.

[Administrative registry operations](NATIVE_CENTRAL_REGISTRY.md#protected-startup-and-writes)
now take an explicit store format. The five published migrations,
protected markers and recovery journals are unchanged. No existing data
was converted. V4 shadow imports remain isolated from admission.
[ADR-007](adr/0007-driver-independent-durable-contracts.md) records
the remaining transition boundaries. All [readiness gates](DURABLE_AUTHORITY_READINESS.md)
remain in force.

Local verification passed the five workflow suites on their pinned
toolchains, including PostgreSQL replica/TLS, MySQL and MariaDB replicas,
Redis and the requirement filters. The serial installer run passed all
13 default tests. The [native matrix](../tests/support/native_admission.sh)
passed all 16 dedicated pairings and the published V4 fixtures passed
on all four drivers. Run generated application fixtures serially when
they share a Cargo target directory.

## Native reliability and recovery · 2026-12-30

Phase 4 reuses the protected journal, serialized central transactions,
process-lifetime worker locks, dedicated catalogs and allocation cleanup.
V5 now supports [offline review](NATIVE_CENTRAL_REGISTRY.md#v5-offline-recovery)
of abandoned leases, incomplete provisioning and uncertain database effects.
Maintenance and tombstones survive reconciliation. Only independently
verified outcomes may release quarantine.

The local [native matrix](../tests/support/native_admission.sh) passed all
16 central and dedicated database pairings on Linux with SQLite, PostgreSQL
18.7, MySQL 9.7.4.1 and MariaDB 12.3.4. Each case used real application
and worker process exits, a concurrent read during an uncommitted write,
restart and fresh admission. [Recovery evidence](DURABLE_AUTHORITY_READINESS.md#recovery-evidence--2026-12-30)
separates process exits from injected failures. The deployment boundary is
one trusted application host. Independent verification of remote database
quiescence remains an operator responsibility. Distributed recovery is
unsupported and public `NativeDurable` activation remains disabled.

## Native application runtime · 2026-12-30

In Phase 3 the configured provider opens the protected V5 registry and
enrolls an explicit set of active tenants. It supplies the same authority
to ingress, dedicated reports, guarded jobs, projections, fleet commands
and scoped resources. The [integration fixture](../src/persistent_registry/native/admission_tests.rs)
exercises policy denial, a database read, an authorized command, HTTP dispatch,
listener checkpoints across retry, failure callbacks and central work on the
same worker. Duplicate projection jobs enter tenant scope once and clean up
the file created by HTTP. The console migrates two published allocations,
replays a receipt and rejects a batch after a revision change.
The local [native admission run](../tests/support/native_admission.sh)
passed all 16 central and dedicated database combinations across SQLite,
PostgreSQL, MySQL and MariaDB. The two-allocation console test uses SQLite.

The application fixture uses SQLite for its report and transport on each
central driver. The separate dedicated catalog tests cover all 16 driver
pairings. [Public activation remains disabled](TENANCY_CONFIG.md#temporary-lab-configuration).
No recovery or cutover behavior changed.

## Native provisioning and fleet management · 2026-12-30

Phase 2 connects the [V5 allocation pool](../src/persistent_registry/fleet/pool/native.rs)
to the existing SQLite, PostgreSQL, MySQL and MariaDB provisioners. The
[matrix](../tests/support/native_admission.sh) exercised all 16 central
and tenant pairings. The [fixture](../src/persistent_registry/native/admission_tests.rs)
covers real database creation, pending exclusion, publication, migration,
retirement and deletion replay. SQLite template cases also cover failed
and interrupted claims, reopening the registry and cleanup. Interrupted
effects stay quarantined. Native provider activation remains disabled.

## Native database integration · 2026-12-30

Phase 1 extends the existing V5 execution and operation leases to the
dedicated server catalogs. Each durable connection belongs to one execution,
even if the next grant has the same tenant and revision. The catalog and its
bounded pools can be reused. Application boot remains disabled for native
authority.

The [local matrix](../tests/support/native_admission.sh) passed all 16
central and tenant pairings across SQLite, PostgreSQL 18.7, MySQL 9.7.4.1
and MariaDB 12.3.4. The [admission test](../src/persistent_registry/native/admission_tests.rs)
exercised tenant separation, nested denial, streaming, rotation during a
transaction, maintenance, cancellation, child exit before commit, rollback,
retained leases after reopen and retirement. Fresh and legacy registry,
lease, fleet, receipt, shadow import and published migration fixtures
also passed on each server engine. This extends DB-07/21 and SEC-05/07/12
evidence for dedicated resources only. Distributed recovery and provider
activation remain gated.

## Native metadata protection after #69 and #71

On 2026-12-30 the experimental native registry gained
[protected startup and recovery](NATIVE_CENTRAL_REGISTRY.md#protected-startup-and-writes).
A private per-store Unix journal binds the target, UUID, version, recovery
epoch and exact committed serial across processes on one host. All guarded
operations use the same lock. Native staging checks the selected V4 store
at boot. A missing marker, unresolved transition or quarantine blocks use.
Server handles use a separate restricted writer. An authorized recovery
requires independent evidence, preserves pending receipts and fences old
handles. These changes leave #66's five migration files and the host-owned
authority unchanged. NativeDurable remains disabled. This experiment does
not protect against control of both stores or authorize production use.

Local synthetic tests passed on SQLite, PostgreSQL 17.12, MySQL 8.4.13
and MariaDB 11.8.9. Each fresh application published and migrated twice,
initialized V4, reopened through configuration, and ran two writer processes.
A third process detected an unexplained serial increase. Restoring the
serial left the original handle and a new worker blocked. Receipt fixtures
also simulated both sides of an uncertain commit and checked recovery.

PR #77 follow-up tests confirmed that SQLite quarantines invalid UTF-8
in both BLOB and TEXT store IDs even after restoration. Reconciliation
now rejects a change of central grant while waiting for the journal lock.
MySQL 9.7.4.1 and MariaDB 12.3.4 fixtures confirmed that startup rejects
a writer with only UPDATE(serial) and succeeds after restoring SELECT.

## Tenant command and migration review (#72–74)

The [consumer workflow](TENANT_COMMANDS.md) adds direct tenant commands
and opt-in Laravel tenant migrations alongside the standard central files
from #69 and configured connection resolution from #71.

On 2026-12-30 the local [Laravel Rust v0.7.0 scaffold exercise](TENANT_COMMANDS.md#official-application-scaffold)
passed on SQLite, PostgreSQL 18.7, MySQL 9.7 and MariaDB 12.3. It installed
twice, used the configured central connection and verified that only the
selected school received the tenant migration. The example still supplies
its own allocation registry, operator policy and report permissions.

The native migration interruption tests passed on all four drivers.
SQLite also rejected a tenant generation rotated during seed authorization.
Server grant validation now reserves Laravel's migration history. Existing
runtime roles need a separate privilege review. Native files remain forward
only and reject fresh operations.

## Native registry publication

Issue #67 aligns native registry publication with Laravel 0.7.0's standard
central and tenant migration paths and names the native tables
`tenants`, `domains`, and `tenancy_meta`. Migration identity names are
unchanged across all five published migrations. Previously applied layouts
require a separately reviewed forward migration. The domains migration
checks both predecessor schemas before creating its foreign key.

On 2026-12-29 the reconciled PR #69 passed local registry, legacy upgrade,
lease, fleet, receipt, shadow import, admission and configured installation
tests on SQLite, PostgreSQL 18.7, MySQL 9.7 and MariaDB 12.3. The installer
suite passed, including SQLite discovery and the PostgreSQL scaffold.
SQLite regressions cover malformed marker storage, trigger changes during
the serial increment and tenant insert, and unrelated predecessor tables.
Writers lock and validate the package-owned marker before incrementing it
and verify the exact increment before tenant work. Quarantine and the
committed serial lower bound remain local to each handle. This provides
no cross-process rollback anchor or production sign-off.

PR #59 proposes a unified typed configuration, ordered provider extension

## Native admission follow-up after #68

On 2026-12-29 the [V5 tests](../src/persistent_registry/native/admission_tests.rs)
passed locally with SQLite, PostgreSQL, MySQL and MariaDB central stores
and dedicated SQLite tenant files. They cover typed identity isolation,
exact handle binding, stale grants and connections, receipt quarantine,
concurrent rotation, cancellation and a separate worker exiting inside a
transaction. The replacement revision stays fenced after rollback.
This is partial evidence for CTX-02/03, DB-07 and SEC-05/12. The release
hold in [readiness](DURABLE_AUTHORITY_READINESS.md) remains in force.
The entries below describe each increment at review time.

Durable roadmap step 7 (#68, based on merged #66) adds a guarded,
identity-only legacy SQLite shadow-import preflight and exact snapshot
copy into a separate empty native V4 staging store on all four drivers.
It refuses additional history/state, existing target data, changed
snapshots and same-store copies. Revisions and tombstones are copied but
the target retains a distinct store ID; no old grants or authority
selection move. Complex existing fleet/receipt/reconciliation migration,
native runtime and verified cutover remain blocked. The four local driver
fixtures passed, including rejection of schema extensions after preview
and verification of source preservation. **Not production ready.**

Durable roadmap step 6 (#66, based on merged #65) adds explicit
host-owned/native-staging configuration selection, fail-closed rejection of
native durable authority, and config-driven explicit staged registry
opening across independent central/tenant adapters. The installer publishes
the three additional staged migrations without overwriting existing files;
configured ID generation delegates to either central registry contract.
Native physical resource/provider admission wiring remains disabled
pending earlier gates. Local review verified configured staging on all
four drivers, fresh installer publication and preservation of host edits.
Console boot checks all registered schema adapters, including adapters
supplied separately from the configured provider.

Durable roadmap step 5 (#65, based on merged #64) adds native V4 receipt
reservation and exact replay, atomic exclusion of admission and lifecycle
changes while an effect is unresolved, and durable inspection after
cancellation and restart. The experimental trusted effect boundary records
acknowledgement, not independently verified physical effects. Native
receipt/lease release after a crash remains intentionally unavailable:
the legacy local filesystem guard cannot establish remote worker
quiescence. No automatic retry or timeout recovery. Local tests passed
on all four engines on 2026-12-29 for cancellation and reopen, conflicting
receipt history, replay and admission exclusion. Cancellation and reopen
do not prove recovery from a whole-machine failure.

Durable roadmap step 4 (#64, based on merged #63) adds native V3 central
pending identity reservation, exact-request replay, cancellation tombstones,
and revision-fenced maintenance state. Pending IDs cannot be created via
the active registry, even after cancellation. Physical provisioning,
activation from a verified placement, pool replenishment, cleanup and
one-use maintenance exceptions still need the existing resource safety
contracts adapted to native receipts and worker recovery. Native execution
remains disabled. On 2026-12-29 the local fleet fixtures passed on SQLite,
PostgreSQL, MySQL and MariaDB. They reject damaged tombstones and zero
placement bindings on read as well as conflicting reservation requests.

Durable roadmap step 3 (#63, based on merged #62) adds an explicitly initialized
native V2 lease schema and private transactional admission/settlement
primitives for all native drivers. V1 does not upgrade automatically.
The existing SQLite runtime and exact authority binding remain active;
native lease primitives are not exposed through protected execution.
Synthetic actual-engine fixtures cover independent issuers, concurrent
rotation, stale work, retained leases on cancellation and reopen, and
wrong-version refusal. Local SQLite, PostgreSQL, MySQL and MariaDB lease
fixtures passed on 2026-12-29, including denial of cross-issuer replay
for reads, child acquisition and settlement on the same store. Fleet,
receipts, offline reconciliation, provider selection and existing data
migration remain outstanding.

Durable roadmap step 2 (#62, based on merged #61) aligns the native central registry
with legacy SQLite lifecycle observers and issuer-local redacted
administrative denial evidence. Native revision CAS now verifies metadata
and predicted status after writes, guards revision exhaustion before
domain mutations and checks canonical alias order. Shared lifecycle and
rollback tests are present in the four native fixtures and the legacy
SQLite fixture. Local review on 2026-12-29 passed fresh and legacy upgrade
fixtures on SQLite, PostgreSQL 18.7, MySQL 9.7 and MariaDB 12.3. The fresh
fixture also verifies that malformed alias order prevents resolution,
replacement and retirement without an observer and leaves the revision
unchanged. Native admission, pending provisioning and durable event
receipts remain separate steps.

PRs #59 and #60 are merged into main. The driver-independent durable
authority roadmap now begins with a proposed shared persistence contract,
implemented by the legacy SQLite and native Laravel registry adapters, and
a separate private admission capability implemented only by the legacy
SQLite adapter. Neither the provider nor any authoritative store is
switched by this change. The common synthetic fixture is included in the
legacy SQLite and all four native engine fixtures. Actual compilation,
driver execution and regression checks remain review gates for this
proposal; no new production readiness or parity sign-off is claimed.
See [ADR-007](adr/0007-driver-independent-durable-contracts.md).

PR #59 adds a unified typed configuration, ordered provider extension
selection and installer publishing of application model/route/central schema
templates. The existing configured report runtime consumes the unified
settings. Privileged lifecycle/resource implementations require explicit
trusted factories; the generated host does not automatically provision or
authorize tenants. The native central schema templates were staged pending
the separate central registry work, now merged in PR #60. The initial proposal supplied regressions
without executing them. No new parity gate is claimed.
The independent review follow-up adds separate central/tenant engine policy,
typed named-connection validation, explicit schema adapter delegation, safer
install diagnostics and configuration intersection tests for all enabled
drivers. The reconciliation with PRs #57 and #58 preserves the authorized
native schema command and extends its collision checks to unified mappings.

Issue #55 adds server fleet console adapters for dedicated PostgreSQL,
MySQL and MariaDB allocations, with unchanged SQLite pool support. The
adapters use the existing provisioners, full-selection authorization, exact
registry revisions and durable maintenance receipts, with native
driver-specific failure settlement. The shared console-provider acceptance
fixture covers preview, denied and duplicate selections, destructive
confirmation, rollback, fresh, seed-once, failure recovery and isolation from
the other tenant and central database. The PostgreSQL 18.7 fixture passed
locally on Rust 1.100.1, including the application CLI subprocess. Mixed
SQLite and server registrations reject lifecycle operations regardless of
registration order. No new phase sign-off or parity claim is made.

Issue #47 adds a [standalone installer](../installer/README.md) for Laravel
for Rust 0.7.0. It wires the console provider and default configuration in
the host source before the application boots. Central schema installation
remains an independent, authorized operation.

Issue #50 scaffolds an application-owned TenantServiceProvider using Laravel's
native nested-provider hook, preserves provider/config edits, and replaces
only the recognized legacy installer registration. All eight installer tests
passed locally on Rust 1.100.1, including real Laravel Rust 0.7.0 fixture
command listings, a health route, reinstall and edited-provider preservation.
Installer formatting and strict Clippy passed; no hosted CI was used.

Issue #56 adds an opt-in package-owned central schema installer on
the generated console provider, using `CentralTenancy` connection and UID
configuration. SQLite, PostgreSQL, MySQL and MariaDB use the native Laravel
schema builder and driver-specific installation locks. The configured
provider and real scaffolded PostgreSQL CLI fixtures cover explicit
authorization, fresh and repeat installs, V1 data preservation and
central/tenant isolation. Local fixtures passed on Rust 1.100.1 for SQLite,
PostgreSQL 18.7, MySQL 9.7.4.1 and MariaDB 12.3.4, including the freshly
scaffolded PostgreSQL application. Server regression cases reject rewrite
rules, prefix primary keys and insufficient trigger metadata privileges.
No new phase or production approval is claimed.

Issue #70 extends the opt-in installer connection selection to Laravel's
configuration-time default or named central connection, with typed override
precedence and no tenant-scope fallback. The native install and provisioning
paths add operation-specific privilege checks for SQLite, PostgreSQL, MySQL and
MariaDB. The package grants no privileges automatically.

On 2026-12-30 PR #71 passed local formatting, strict Clippy, installer,
registry and legacy upgrade checks after integration with PR #69. Disposable
SQLite, PostgreSQL 18.7, MySQL 9.7 and MariaDB 12.3 fixtures covered installation
and isolation. The MySQL partial-revoke test verified refusal before table
creation. A PostgreSQL non-owner verified a current schema and was denied a
pending upgrade. A fresh PostgreSQL application ran migrations and installation
using the environment default. Local tests and strict Clippy passed with
default, SQLite-only, PostgreSQL-only, MySQL-only, all features and no default
features. Hosted checks did not start. The authoritative registry backend is
unchanged.

Issue #44 adds [configured tenant reports](../src/README.md#running-a-tenant-report)
on existing read-only SQLite files. The console provider supplies the authority,
catalog and guarded connection. This path uses static configuration and has
no dependency on the central installer or durable fleet registry.

Issue #49 extends those reports to dedicated PostgreSQL, MySQL and MariaDB
databases through the optional typed ServerTenancy section. Local synthetic
verification on Rust 1.100.1 passed for SQLite, PostgreSQL 17.12, MySQL 9.7.4
and MariaDB 11.8.9, including overlapping record IDs and unavailable/denied
targets. The default configured-run and provider suites (11 tests),
driver-free provider suite (5 tests), formatting and strict all-feature
all-target Clippy passed. The server fixture versions differ from the earlier
structural lab; no new hosted CI or production access was used.

Issue #43 adds [console-only registration](../src/README.md#console-only-hosts)
for installation and feature-enabled fleet commands. The HTTP provider retains
its existing ingress and installation behavior. The host still owns authorization
and storage configuration.

Issue #51 adds rollback, fresh and seed to the configured SQLite pool fleet
commands, retaining separate central migration and pending migration behavior.
The new lifecycle test uses two disposable tenant databases and a central
sentinel: previews preserve tenant bytes and receipts, destructive commands
require confirmation, denied/unknown targets fail, and a definitively rolled
back seeder can be retried. All 22 Phase 5A tests, ten focused durable operator
tests and six provider tests passed locally on Rust 1.100.1. Server maintenance
APIs remain separate from the SQLite fleet console adapter.

**Phase 5B and 5C signed off on 28 December 2026 for the tested Linux lab.** The owner accepted the [exact-commit local evidence](#phase-5-sign-off-evidence) for 31 mandatory requirements. PR #40 merged at `a9ec967` and PR #39 at `6eb63ab`. The [remaining full-parity work](#remaining-full-parity-work) tracks the boundaries of that approval.

**Phase 5A signed off on 28 December 2026 for the single-host Linux/SQLite lifecycle lab.** The [owner decision and exact-commit CI evidence](PHASE_5A.md#owner-sign-off) cover eight rows on Laravel Rust 0.7.0.

**Phase 4 signed off on 28 December 2026 for the Linux resource and worker lab.** The [owner decision and exact-commit CI evidence](PHASE_4.md#owner-sign-off) cover all 20 rows on Laravel Rust 0.7.0.

**Phase 3b signed off on 27 December 2026 for the shared PostgreSQL 18.7 lab.** The [owner decision and CI evidence](PHASE_3B.md#owner-sign-off) cover DB-14 through DB-20 on Laravel Rust 0.7.0.

**Phase 3a signed off on 27 December 2026 for the structural database lab.** The [owner decision and exact-commit CI](PHASE_3A.md#owner-sign-off) cover all 20 requirements for SQLite, PostgreSQL 18.7, MySQL 9.7.4, and MariaDB 12.3.4. The implementation merged in PR #34, and [Package CI passed on main](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52161730493).

**Phase 2 signed off on 27 December 2026 for the driver-free and SQLite lab configurations on Linux.** The [owner decision and evidence](PHASE_2.md#owner-sign-off) cover all 18 requirements and the exact [post-merge CI results](PHASE_2.md#post-merge-verification).

**Phase 1 foundation signed off on 27 December 2026 for the single-host Linux/SQLite lab.** The [owner decision and evidence index](PHASE_1.md#owner-sign-off) cover all fourteen functional rows, applicable security checks, and the [post-merge CI results](PHASE_1.md#post-merge-verification). The package uses Laravel Rust 0.6.0 and fresh SQLite schema v4. Earlier milestones below retain the original versions and limitations for traceability.

The Phase 1 review follow-up covers concurrent writes through the durable SQLite catalog, rejected local tenant lifecycle operations, a typed application profile and canonical identity properties. The evidence index records the exact verification runs for the single-host lab.

**Repository:** [educonectgh/rust-tenancy-lab](https://github.com/educonectgh/rust-tenancy-lab)

## Phase 5 sign-off evidence

All 39 mandatory Phase 5 rows have lab-scope approval: eight in [Phase 5A](PHASE_5A.md#owner-sign-off), nine in [Phase 5B](PHASE_5B.md#owner-sign-off) and 22 in [Phase 5C](PHASE_5C.md#owner-sign-off). Optional OPS-08 has in-process workflow evidence. Persistent scheduling and resume remain deferred.

On main at `6eb63ab937bfa5e8fc44746a1c8a11bc96be05c3`, 127 local test executions passed, including the PostgreSQL, MySQL, MariaDB and Redis runs below. Formatting and strict all-feature Clippy passed.

The follow-up at `c7e078961188a8fa187eb7e299b173bb7129be37` adds PostgreSQL commit cancellation and recovery, batch visibility across commit and rollback, and physical projection transitions through force-delete. All 117 default Phase 5 test executions and all three `postgres_isolation` tests passed. Formatting and strict all-feature Clippy passed on the follow-up.

| Evidence | Local command |
|---|---|
| Default Phase 5 suites and claim recovery | `cargo test --locked --offline --no-fail-fast --lib --test domains --test durable_admission --test identification --test phase5a --test secrets -- --test-threads=1` |
| Dedicated server and shared PostgreSQL checks | `cargo test --locked --offline --all-features --no-fail-fast --test postgres_isolation --test postgres_shared_schema --test mysql_isolation -- --test-threads=1` |
| MariaDB checks | Run the same `mysql_isolation` target with `TENANCY_MYSQL_FLAVOR=mariadb` and the MariaDB fixture port. |
| Redis scoped store | `cargo test --locked --offline --all-features --test durable_admission res_04_ -- --ignored` |
| Formatting and lint | `cargo fmt --all --check` and `cargo clippy --locked --offline --all-features --all-targets -- -D warnings` |

The environment used Linux, Rust 1.100.1, Laravel Rust 0.7.0, PostgreSQL 18.7, MySQL 9.7.4.1, MariaDB 12.3.4 and a disposable Redis 7 Alpine instance. The server and Redis checks used synthetic loopback fixtures. The owner accepted these local results for the lab sign-off. GitHub Actions were skipped on the reviewed commits. The 5B and 5C guides record the earlier hosted checks and the later billing block.

## Phase 6 regression baseline

The owner approved the [Phase 6 lab scope](PHASE_6.md#owner-approval) on 2026-12-28 using the passing local regression matrix at `c8536ee`. The earlier baseline below is retained for comparison.

The local baseline passed on Linux with Rust 1.100.1 and Laravel Rust 0.7.0, using review commit `5c4fc5bda5d1c0346b964ace9abbb43d957cd27a` plus the [recovery fixture](../tests/recovery.rs) change (blob `05f54a4aaf56c5ee5866228760050a462ab29f62`). The run used locked dependencies and disposable stores.

| Scope | Result |
|---|---|
| Default SQLite suite with loopback delivery | 196 passed with `cargo test --locked --offline --no-fail-fast -- --test-threads=4`. |
| Driver-free suite | 48 passed with `cargo test --locked --offline --no-default-features -- --test-threads=1`. |
| PostgreSQL 18.7 | Nine passed across `postgres_isolation`, `postgres_shared`, `postgres_shared_schema`, `postgres_replica`, and `postgres_tls` with `--all-features`. |
| MySQL and MariaDB | Three passed per engine with [the replica fixture script](../tests/support/test_mysql_replica.sh), including isolation and physical replica routing. |
| Redis 7 | The dedicated `res_04_` test passed against a disposable Redis instance with `--all-features -- --ignored`. |
| Quality | Formatting and strict all-feature, all-target Clippy passed. |

The synthetic recovery fixture starts a separate Laravel worker on the guarded SQLite queue, kills it during an admitted tenant transaction, and verifies rollback, live-worker reconciliation denial, offline lease archival and a write through a fresh tenant catalog. The old catalog is denied and the other tenant's record is preserved. [Recovery test](../tests/recovery.rs)

DB-11 remains blocked on Laravel Rust 0.7.0. The native database API has a fixed driver set and no public driver registration. SQL Server needs an owner-approved integration path. [Driver enum](https://github.com/laravel/rust-framework/blob/8336a86f239bbc495434dc3fb99fad769ae12743/crates/database/src/db.rs#L100) · [Connection dispatch](https://github.com/laravel/rust-framework/blob/8336a86f239bbc495434dc3fb99fad769ae12743/crates/database/src/db/driver/options.rs#L45)

## Interactive tenant shell evidence

OPS-12 is implemented on the review branch for the Linux and SQLite lab. The native Laravel console test scripts two reads from the selected tenant, denies other-tenant and central access, and verifies that exit leaves neither tenant scope nor an execution lease. An authority rotation closes the shell before the next command runs. The ten focused operations tests passed with `cargo test --locked --offline --test durable_admission ops_`. [Test](../tests/durable_admission/phase5b.rs) · [Operator setup](../src/README.md#interactive-tenant-shell)

## Tenant monitoring evidence

FEAT-13 is implemented on the review branch for the Linux and SQLite lab. The test sends distinct HTTP responses and runs real guarded SQLite jobs for two tenants. Tenant A sees only its own trace and job. Tenant B's failed retry is visible only in B's view and to the explicitly authorized central operator. Prior revision events are hidden after rotation. Monitoring output omits fixture secrets from request paths, headers, query strings, job inputs and handler errors. The focused `feat_13_` test and all 198 tests in the default SQLite suite passed. [Test](../tests/durable_admission/sqlite_workers.rs) · [Setup and limits](../src/README.md#tenant-monitoring)

## Tenant auth and permissions evidence

FEAT-14 uses Laravel's public request guard with revision-scoped first-party bearer tokens and the existing browser session guard. The SQLite test verifies overlapping user IDs, issuer, audience and guard separation, live membership, exact-token revocation and tenant rotation. OAuth delegation and provider flows remain outside the tested contract. [Auth setup](../src/README.md#tenant-auth-and-api-tokens)

FEAT-15 checks roles and per-object media ACLs against the live tenant store. Two independent registry and store handles exercise overlapping user IDs and filenames, deny an ungranted object and a different identity issuer, and observe role and ACL changes in A without affecting B. Mutable permission decisions are uncached. The focused `feat_14_` and `feat_15_` tests passed on Laravel Rust 0.7.0. [Permissions setup](../src/README.md#tenant-permissions-and-private-media) · [Tests](../tests/durable_admission/phase4.rs)

## Tenant frontend evidence

FEAT-16 passed locally on Laravel Rust 0.7.0 with `cargo test --locked --offline --features inertia --test durable_admission feat_16_`. The test renders native Inertia pages and a partial reload from admitted tenant scopes, resolves distinct registered Vite origins, denies cross-tenant cookies and missing or foreign CSRF tokens, and confirms a valid write changes A while leaving B's overlapping record intact. Coverage is limited to public fingerprinted production assets and the documented Inertia routes. [Integration setup](../src/README.md#tenant-frontend-routing) · [Test](../tests/durable_admission/phase4.rs)

## Tenant admin evidence

FEAT-17 passed locally with `cargo test --locked --offline --test durable_admission feat_17_`. Native Laravel routes authorize reads and writes separately after tenant admission and session CSRF protection. The SQLite fixture uses overlapping user and record IDs. A's editor cannot read or change B's record or create a tenant through the central operator route. B's viewer can read but cannot write B's record. Positive controls verify a scoped write and an independently authorized central action. [Admin setup](../src/README.md#tenant-admin-routes) · [Test](../tests/durable_admission/phase4.rs)

## Local deployment evidence

FEAT-18 passed on Linux with Podman, Rust 1.100.1, Laravel Rust 0.7.0, PostgreSQL 18.7, a temporary SQLite registry and Redis 7 Alpine. `TENANCY_CONTAINER_ENGINE=podman sh examples/deployment_lab.sh` verified tenant-distinct database rows and Redis values with overlapping keys, rejected missing and malformed ports, and failed readiness after each service was stopped. Readiness recovered after Redis restarted. Formatting, shell syntax and strict Clippy for the probe passed. [Reproduction and operational limits](../examples/DEPLOYMENT.md)

## Rust scope helper evidence

FEAT-19 exposes the existing issuer-bound central and tenant helpers as public Rust APIs. Foundation tests cover successful operations, explicit missing, conflicting and stale scope errors, and rejection when pending work is polled under a different scope. The locked driver-free foundation and default foundation and authority suites passed. [Helper setup](../src/README.md#rust-scope-helpers) · [Tests](../tests/foundation.rs)

## Application integration documentation

FEAT-20 documents the application's responsibilities for shared auth, billing, custom domains and HTTPS, including ownership verification, scoped authorization and failure recovery. The guide distinguishes tested package boundaries from provider workflows that require application verification. This is documentation evidence. [Application integration guide](APPLICATION_INTEGRATIONS.md)

## Remaining full-parity work

- **Lifecycle and fleet coverage (TEN-11–15, DB-28–30, OPS-13–14).** Additional provisioning strategies for the Phase 5A lifecycle require their own evidence. Server maintenance acceptance covers the documented dedicated database configurations. Schema replay for broader catalog objects and shared server layouts remains open. [Phase 5A](PHASE_5A.md) · [Phase 5B](PHASE_5B.md)
- **Queue composition and scheduling (OPS-07–08).** Guarded batches and registered checkpointed steps are the accepted lab equivalent. Native batch and chain integration remains outside the verified scope. Durable scheduling and workflow resume are deferred optional work. [Queue boundaries](PHASE_5B.md#owner-sign-off)
- **Assets, URLs and live delivery (RES-07/13/14/16/17/20).** Arbitrary storage origins, shared-host path signing, additional Vite modes, live provider acceptance and WebSocket delivery still need evidence. Ambiguous sends require reconciliation before retry. [Integration boundaries](PHASE_5C.md#owner-sign-off)
- **Synchronization (FEAT-05–07).** Evidence covers versioned pivots and tombstones. Application business-record cleanup and custom fields remain listener responsibilities and need integration evidence if included in a parity claim. [Sync boundaries](PHASE_5C.md#recovery-and-security)
- **Phase 6.** The owner approved OPS-12 and FEAT-13–20 for the tested lab. SQL Server (DB-11) remains the open mandatory implementation row and blocks full v4 parity. The broader gate still requires independent isolation review, benchmarks, a combined pilot, and a restore and rollback drill. Production migration, release and publication require separate owner approval. [Lab approval](PHASE_6.md#owner-approval) · [Acceptance catalog and phase gates](../SPEC.md#6-incremental-delivery-and-phase-gates)

## Completed or observed

- Primary-source [research baseline](research/Rust_Tenancy_Technical_Research_Report.md) completed and merged in [PR #1](https://github.com/educonectgh/rust-tenancy-lab/pull/1). Tracks 130 grouped parity requirements, 103 source/test/config files and five community crates; it is not evidence of implemented parity.
- The first Laravel Rust 0.4.0 build and public-facade smoke test passed on [GitHub Actions](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/49876715550), using Rust 1.99.1. The experiment is retained in [PR #2](https://github.com/educonectgh/rust-tenancy-lab/pull/2); the committed-lockfile repeat was not completed. No tenancy functionality was tested by that build.
- The project owner chose to simplify: keep research and package implementation in the same private repository, develop incrementally, and use stand-alone experiments only for material uncertainties.
- The foundation implements validated tenant identifiers, central registry lookup and explicit central and tenant scopes. The application authorizes operations before scope entry.
- Laravel Rust 0.4.0 route middleware reads a matched `{tenant}` parameter, runs the application policy and central registry lookup, and scopes downstream route middleware and handler dependencies. This is partial evidence for ID-04 and ID-13. Framework-wide middleware, tenant-local sessions and resource isolation remain separate work.
- Foundation tests exercise missing and conflicting scope, registry results, concurrent siblings, nested return and error paths, cancellation, pending futures resumed under a different scope and spawned tasks. This is partial evidence for CTX-02, CTX-03, CTX-04 and CTX-13 in the research baseline. Framework and resource parity remain unverified.
- Local verification on Rust 1.100.1 passed with `cargo test --locked --offline` (9 foundation tests and 5 Laravel Rust HTTP integration tests) and `cargo clippy --locked --offline --all-targets -- -D warnings`.

## SQLite query isolation milestone

- The pinned Laravel Rust source resolves a default table builder through the manager's future-local default and a named builder through its explicit name. A connection-bound builder retains the native connection entry. These paths reach the native query-start hook through that entry. [Manager and default selection](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db.rs) · [Builder connection resolution](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/builder.rs) · [Query execution](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/query.rs)
- The pinned transaction source calls a guard on root begin and savepoint begin. SQL run through a transaction reaches the query hook. Native commit and rollback dispatch directly to transaction lifecycle commands. [Connection transactions](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/connection.rs) · [Transaction lifecycle](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/crates/database/src/db/transaction.rs)
- The slice registers explicit tenant-to-name ownership in a private Laravel manager with read-only SQLite connections. It checks ownership at lookup and on every poll of a read or transaction. The application uses its existing tenant route middleware and authorization policy. [Database API](../src/database.rs)
- The native hook test verified that a retained transaction rejected a query and a savepoint under the wrong tenant, yet allowed that tenant to commit the original insert. The owning tenant read the committed row afterward. [Native hook test](../tests/native_database_hooks.rs)
- The guarded integration tests verified that authorized HTTP requests for A and B read different records with the same ID through ordinary and transactional reads. The tests exercised explicit connection selection, retained handles, missing and conflicting scope, and rejection of hard links to another tenant's file. Laravel transaction observers confirmed savepoint rollback after callback failure, outer commit, and root rollback when a pending transaction was polled under a different tenant. This is partial evidence for DB-01, DB-07, DB-21 and SEC-02. [SQLite integration tests](../tests/database_isolation.rs)
- Local Rust 1.100.1 verification passed with `cargo test --locked --offline --test database_isolation --test native_database_hooks` (5 tests), `cargo test --locked --offline` (19 tests), and `cargo clippy --locked --offline --all-targets -- -D warnings`.

## SQLite write milestone

- `TenantDatabases::sqlite_writable` opens existing tenant files for writes. `TenantConnection::update_text` binds a text value and updates by integer ID through the existing guarded transaction callback. A nested update uses a savepoint and commits with the outer transaction. The original `TenantDatabases::sqlite` constructor keeps SQLite read-only. [Database API](../src/database.rs)
- Integration tests verify that the owning tenant's change persists, a retained handle rejects unscoped and cross-tenant updates, and the other tenant's row stays intact. Dropping a pending callback or resuming it in a different tenant scope rolls back the update. A failed nested callback rolls back its update while the outer transaction can still commit. This extends partial evidence for DB-21 and SEC-02. [SQLite integration tests](../tests/database_isolation.rs)
- Local verification on Rust 1.100.1 passed with `cargo test --locked --offline` (21 tests) and `cargo clippy --locked --offline --all-targets -- -D warnings`.

## Authorized execution foundation (reviewable increment)

- [ADR-001](adr/0001-tenant-identity-and-model-contracts.md) and [ADR-002](adr/0002-authorized-tenant-execution.md) reconcile the historical PR #5 proposals with the authorized implementation. Both remain proposed pending owner review; no phase exit or complete parity claim.
- `Authority` is a trusted process-local issuer; verifier-bound snapshots are not grants. Manual and HTTP scope entry consume explicitly issued grants, validate the current incarnation and the exact parent execution, and deny stale or foreign authority. HTTP captures generation before its policy/registry awaits. SQLite handles/catalog entries and private-adapter BoundRegistry lookups require matching issuer, not just a matching ID.
- Retirement/rotation stops new local admissions; closed parent executions cannot be revived by resumed/dropped descendants. Rotation is coarse per tenant; real durable registry, actor/action-scoped revocation, multi-node invalidation, admitted resource leases and drain/quarantine remain outstanding. Do not reassign files or assume cancellation after native commit dispatch proves no mutation.
- Previous local 21-test results are historical evidence for main before this change, not test results for the new branch.

| Partial requirement trace | New evidence to execute in package CI | Remaining coverage |
|---|---|---|
| CTX-02/03/04, SEC-02/05 | `tests/authority.rs`: foreign issuer, stale grant/snapshot, retirement/recreation, central rotation, suspended scope, closed parent | Persistent keys/CRUD, independent actor grants, permitted transition design, panic/timeout, distributed freshness |
| CTX-13, SEC-01/04 | `one_thousand_concurrent_authorized_operations_are_isolated` and existing sibling/spawn tests; 1,000 synthetic scope operations | Real resource workloads, memo/log markers, child/stream/job propagation |
| ID-04/13, CTX-01, SEC-09 | `authorization_for_retired_incarnation_cannot_admit_recreated_tenant`; existing HTTP policy/order tests | Provider, all identification strategies, stream/session ordering |
| DB-01/02/07/21, SEC-02/05/07 | `stale_catalog_and_retained_connection_deny_new_incarnation_and_foreign_issuer`, `retiring_an_incarnation_prevents_suspended_transaction_from_resuming`, `revoked_successful_callback_cannot_commit`; preserve native-hook tests | Checkout/pool limits, real lifecycle drain, after-commit and other native paths, other engines, SQLite memory and provisioning |
| NFR-02/07/08 | Compile-fail grant/verifier examples; package workflow with pinned test toolchains and locked dependencies, format and Clippy | Record checks for reviewed commit; no inferred passing results |

The exact commit-specific CI evidence for this increment is tracked in [PR #8](https://github.com/educonectgh/rust-tenancy-lab/pull/8) and its checks. Review the completed checks for the current head before accepting the change. Neither source inspection nor a workflow definition is an executed test.

## Typed identity and model contracts (reviewable increment)

- [ADR-001](adr/0001-tenant-identity-and-model-contracts.md) specifies the proposed typed, namespace-qualified local mapping using native Laravel Rust UUID/ULID types and application-defined key tags. No new dependency or ORM. `TenantModel`, `TenantDomain`, `TenantModelSource` and `ModelRegistry` expose application-controlled contracts and map returned records under the bound central execution boundary.
- `ResolveTenant::with_key_parser` permits an explicit typed route mapping; default text behavior survives. Full identity flows through policy, registry, generation snapshot and guarded resource access.
- [Typed tests](../tests/typed_identity.rs) exercise TEN-02/TEN-03 (v3/v4), including custom records, typed round-trips, aliases and namespace collisions, model mismatch and a native Laravel Rust model with a non-default key column. [SQLite tests](../tests/database_isolation.rs) extend partial DB-21/SEC-02 evidence to two owners with equal key payloads. Review the stacked PR's committed CI checks for executed evidence.
- At the typed-identity increment TEN-02/TEN-03 were partial: durable CRUD, collation/uniqueness, host resolution and TEN-04 generation were still outstanding. The persistence increment below provides new partial evidence. Phase 1 exit still requires lifecycle admission and fencing/drain, among other acceptance criteria.

## Persistent central registry (reviewable increment)

- [ADR-003](adr/0003-durable-central-registry.md) proposes a dedicated SQLite adapter using native Laravel transactions and exact canonical BLOB keys, with independent registry identity, per-record revision, tombstone retirement and explicit bootstrap/open. No automatic migration, resource provisioning, deletion or reactivation.
- `TenantMetadata` validates a bounded JSON object separate from reserved fields. `TenantIdGenerator` supports custom candidates and built-in UUID/UUIDv7/ULID/integer/text/hex generation; supplied IDs are preserved, duplicate retries bounded and no blind retry for other failures. Already locked serde_json/getrandom/uuid/ulid dependencies become explicitly declared.
- [Persistent registry tests](../tests/persistent_registry.rs) cover restart/readback, typed/case/namespace collisions, authorized CRUD and stale revisions, concurrent independent-handle allocation/CAS/generator collisions, metadata rejection, foreign stores/scope, maximum revision and malformed persisted records. Partial TEN-01/03/04/05 and SEC-02 evidence; review committed CI before accepting. The existing application model contract remains available.
- Durable revision checks fence registry mutation and detect stale observations; they do **not** fence HTTP/grant admission or already admitted external effects. SEC-05/12 distributed authority, durable leases/drain, domain ownership (TEN-07/08), other engines and production migration remain open. Phase 1 exit is not claimed.

## Durable admission and resource fencing (reviewable increment)

- [ADR-004](adr/0004-durable-admission-and-drain.md) proposes atomic revision-checked execution and operation leases on the existing native SQLite registry, schema v2. `DurableAuthority` observes before policy and consumes a single-use grant only after transactional admission. `ResolveDurableTenant` and separate durable SQLite catalogs reject stale or foreign access without falling back to local-only handles.
- [Focused synthetic tests](../tests/durable_admission.rs) exercise independent issuer/manager handles, rotation during HTTP policy and during an admitted native transaction, new revision drain denial, old-operation rejection, normal release, native-error and canceled-operation quarantine across reopen, retirement, lease-store failure and distinct tenant records. This extends **partial** SEC-05/12, DB-07/21, CTX-02/03 and SEC-02/07 evidence. Review exact PR checks; source/test definitions alone are not executed evidence.
- Quarantine deliberately remains after uncertain outcomes, with no TTL or public forced release. New revision admissions wait on older outstanding execution or operation leases; older admitted native effects may settle. Same-revision operations can coexist. Stable file mappings and trusted writers remain required; no physical reallocation, production migration, cross-process/network partitions, audited recovery or complete framework/resource fencing is claimed.

## Central domain ownership (TEN-07/08, partial SEC-05/12)

Schema v3 adds a primary column and alias rows under one normalized lookup. Central replacement, transfer and retirement update names and owner revisions atomically. See [API and limits](../src/README.md#central-domain-ownership) and [synthetic tests](../tests/domains.rs) for concurrent claims, rollback, stale and missing authority, promotion, persistence and retirement. Check PR CI for execution evidence. The trusted SQLite adapter requires fresh files. HTTP resolution, lifecycle notifications, external invalidation and recovery remain open.

## Pinned research baseline

| Reference | Version / revision |
|---|---|
| Laravel Rust | [0.4.0](https://github.com/laravel/rust-framework/tree/4271251a0a4839c8698088f9e2f2137289a86450) |
| Stancl stable | [v3.10.1](https://github.com/archtechx/tenancy/tree/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526) |
| Stancl development | [v4 snapshot](https://github.com/archtechx/tenancy/tree/0b3ab816a0d32783e4a59768b637ceb4a19863fd) |

## Incremental roadmap

| Stage | Focus |
|---|---|
| 1. Foundation | Tenant identity and contracts, central registry, execution scope and lifecycle. |
| 2. Identification and integration | Tenant resolution, framework provider, lifecycle extensions and bootstrapping. |
| 3. Database tenancy | Structural isolation, provisioning and migrations, shared database and schema strategies, security tests. |
| 4. Cross-cutting resources | Cache, storage, sessions, authentication, queues, background jobs and events. |
| 5. Remaining parity | Advanced life cycle, synchronization, console and other documented v3/v4 behavior; engine-specific integrations. |
| 6. Stabilization | Complete parity evidence, security review, documentation, benchmarks where valuable, pilot and release decision. |

The [source directory](../src/README.md) describes the first responsibilities. Each stage is developed with relevant normal and adversarial tests. The original [P0 experiment plan](P0_EXPERIMENT_PLAN.md) remains a reference, not a mandatory separate gate.

## Phase 3a structural database lab

The owner approved PostgreSQL database-per-tenant as the first Phase 3a slice. PostgreSQL schema isolation follows, then the remaining SQLite acceptance work, MySQL and MariaDB. Phase 3b owns shared-row enforcement. See the [Phase 3a entry gate](../SPEC.md#6-incremental-delivery-and-phase-gates).

The first slice uses an opt-in native PostgreSQL catalog backed by the existing single-host SQLite lease registry. The real-engine fixture exercises pre-provisioned databases, dedicated runtime roles, active transaction drain and cancellation. See the [supported scope and verification command](../src/README.md#postgresql-database-per-tenant-lab).

The schema slice uses distinct PostgreSQL schemas and roles in one database. Package CI pins PostgreSQL 18.7 for the schema tests and the database-per-tenant regression. See the [schema lab scope](../src/README.md#postgresql-schema-per-tenant-lab).

The SQLite follow-up covers the in-memory portion of DB-07. The catalog uses one private connection per tenant and a trusted central initializer. The regression updates overlapping IDs in independent A/B stores, rejects the other tenant's connection name, and checks each value after reuse. The existing file-backed tests cover physical file ownership. See [SQLite catalog scope](../src/README.md#sqlite-catalogs) and the [isolation tests](../tests/database_isolation.rs).

The [SQLite recovery suite](../tests/recovery.rs) checks retired-file checkpointing and sidecar cleanup under an offline worker lock. The checked SQLite runtime entry rejects attachment statements and batches, including those submitted through the native query-start hook.

The [Phase 3a evidence index](PHASE_3A.md) records the executed configurations, supported boundaries and operating constraints.

## Open decisions

Final crate name, license and publication; concrete public API and crate topology; database enforcement beyond the current SQLite operations and supported engines (including SQL Server); queue restoration strategy; migration and release policy.

Update this document following meaningful design changes or tested capabilities. Do not mark unimplemented or untested functionality as feature parity.

## Laravel Rust 0.6.0 compatibility (26 December 2026)

The package now pins 0.6.0 with only database-sqlite enabled. The original 0.4.0 research and earlier results above are historical. See the [upgrade guide](https://github.com/laravel/rust-framework/blob/v0.6.0/docs/upgrade.md) for changed table naming, authentication defaults, queue dispatch and retry behavior. This adapter uses explicit tables, connection names and application policy.

[Native query execution](https://github.com/laravel/rust-framework/blob/90557bbd313caab511cdeb703aea88b7e91d4214/crates/database/src/db/query.rs#L1107-L1147) can retry a pooled query once after a lost connection. Explicit and joined transaction sources are excluded. Root begin can reconnect before entering the callback. Registry mutations use transaction handles and tenant text writes join the named connection's native transaction. Keep all mutations inside this boundary. Never replay a callback after an uncertain commit. Reads can reconnect and require stable, trusted physical mappings throughout admission.

The [effect-count regression](../tests/database_isolation.rs) checks rollback of a nested update and its trigger, followed by one committed effect. This tests transaction participation. The disconnect analysis is source inspection, without transport fault injection. See locked package CI for both pinned Rust versions.

The trigger regression initially observed two affected rows for one direct update. The pinned [SQLite driver](https://github.com/laravel/rust-framework/blob/90557bbd313caab511cdeb703aea88b7e91d4214/crates/database/src/db/driver/sqlite.rs#L606-L614) uses total_changes, including trigger effects. The SQLite adapter now reads changes() within the same transaction to report only direct rows.

## Registry lifecycle notifications (CTX-09)

[Lifecycle tests](../tests/lifecycle.rs) cover paired tenant and domain notifications, duplicate rollback, transfer, promotion, retirement and unscoped denial. [Delivery limits](../src/README.md#tenant-and-domain-notifications-ctx-09) apply to each registered writer. Native Laravel Rust 0.6.0 transaction callbacks release committed notifications. Queued lifecycle pipelines remain later work.

## Offline reconciliation proposal (SEC-05/12, OPS-16)

[ADR-005](adr/0005-offline-reconciliation.md) supersedes earlier recovery limits only for the trusted single-host SQLite experiment. Fresh v4 files require the guard sidecar. [Process test](../tests/recovery.rs) covers live-worker denial, process death, rollback, revision and incident checks, atomic archival and resumed admission. Unknown business outcomes remain quarantined. External evidence and authorization must come from the application.

## Administrative denial evidence and fixture reset (OPS-15/16, SEC-11)

[Safety tests](../tests/safety.rs) exercise a fresh [synthetic registry helper](../tests/support/isolated.rs), parallel directories, panic cleanup, rejected central file mapping, denial identity, bounded retention and redaction. The package reserves domain columns in top-level metadata. [Audit limits](../src/README.md#reviewable-administrative-denials) include process-local retention and trusted policy references. The diagnostic buffer is separate from the offline recovery journal.

## Phase 2 work in parallel with Phase 1 review

The compatibility default enables the existing SQLite adapter. The Phase 2 contracts compile with no default features. [Private attributes](../src/secrets.rs) use Laravel Rust 0.6.0 authenticated encryption with explicit central scope and typed purposes. [Tests](../tests/secrets.rs) cover rotation, tenant and field mismatch, denied access, malformed input and redacted diagnostics (TEN-06). No schema or production credential changes.

## Execution lifecycle (CTX-06/07/10 and synchronous TEN-10 foundation)

[Bootstrap tests](../tests/bootstrap.rs) exercise selection, invalid dependency order, partial startup, cancellation, observer failure, reverse cleanup and quarantine. The [pipeline](../src/lifecycle.rs) runs inside the authorized local tenant boundary. Activation and cleanup own no SQL API. Queued lifecycle work and asynchronous resource shutdown are outside this increment.

## Early request boundary (ID-01–05, ID-07–08, ID-10–12)

[Laravel integration tests](../tests/identification.rs) use synthetic host, path, header, query, Origin and external identities. They check conflicts, unavailable or ambiguous mappings, projection limits, policy, stale admission and central separation. [Ingress and deployment boundaries](../src/README.md#early-http-identification) document the Laravel 0.6 proxy filter and original URI behavior. No SQL driver or second ORM is required.

## Provider, features and explicit installation (CTX-08 and OPS-09)

The [public provider](../src/provider.rs) registers early middleware, named app hooks and a separately authorized central installation command. [Installation and upgrade tests](../tests/provider.rs) verify repeated boot, invalid feature declarations, skipped writes, wrong authority, tenant invocation, fresh install and populated V1 upgrade. Native schema execution was exercised on isolated SQLite only. The core contract and command also run without a database driver. [Integration instructions](../src/README.md#install-on-laravel-rust-060).

## Integrated request ordering and scope (ID-13 and CTX-01)

The [automatic application](../tests/automatic.rs) uses the provider, Laravel route binding, a transient injected service and native request authorization and validation. The driver-free run passed 45 tests including compile-fail controls and 500 pairs of synchronized A/B requests. Cancellation reverted the partial activation before permit release. The [Phase 2 review index](PHASE_2.md) records the obligations of application adapters and the follow-up security gates.

## Phase 3b shared-row implementation

The shared PostgreSQL catalog started after [PR #27](https://github.com/educonectgh/rust-tenancy-lab/pull/27). It binds dedicated roles to canonical tenant IDs and uses forced RLS, scoped predicates, and a transaction-local marker. [PR #30](https://github.com/educonectgh/rust-tenancy-lab/pull/30) merged the completion work for declared ownership and checked row operations. The [acceptance evidence](PHASE_3B.md) records the final lab scope and tests.

## Laravel Rust 0.7.0 upgrade candidate

Owner approved the upgrade on 27 December 2026. Prior sign-off and Phase 3b first-slice results are evidence on 0.6.0, not 0.7.0. [Exact upstream comparison and candidate verification](UPGRADE_070.md). The manifest and candidate lock target 0.7.0; all existing checks remain required.

## Phase 4 queue experiment

The [synthetic A/B test](../tests/durable_admission/queue.rs) runs one Laravel Rust 0.7.0 worker on a central SQLite queue. Its authenticated envelope carries tenant ID, registry revision and model ID. Both tenants retry against the same model ID in separate databases. A's terminal failure hook restores A's scope, and B succeeds on retry. A job queued before registry rotation and a job whose stored envelope was replaced fail with zero tenant model reads, including in their failure hooks.

The queue fixture applies Laravel Rust's native queue migration. Successful batches and chains preserve tenant scope through retries. Batch `then`, `catch`, and `finally` callbacks and chain `catch` callbacks independently authenticate their own envelopes and enter the tenant scope. Stale and tampered batch members, chain continuations, and callbacks make zero tenant model reads. A rejected chain continuation also prevents the remaining job from running.

A separate single-worker test queues A work, switches the caller to B before consumption, and confirms A and B each read their own record. An explicitly authorized central job reads the central queue in central scope. B's central submission is denied, and a valid tenant envelope submitted through the raw transport as a central job fails with zero protected reads. This supplies fixture evidence for OPS-01 and OPS-02.

The worker timeout fixture records requeue and lease state before the next job. A timeout after a tenant read settles leaves zero leases, and A's requeued attempt succeeds after B runs. A timeout during active admission clears task-local scope and retains the unsettled execution lease. B still runs, and after A's registry revision rotates, its stale retry performs zero model reads. This provides timeout and requeue evidence for OPS-03. Recovery of abandoned leases and concurrent worker coverage are separate from this fixture.

The [worker boundary proof](../tests/durable_admission/worker_boundary.rs) uses Laravel's public custom driver interface to reject an ordinary model-bearing job at reservation. The unguarded control restores its model on execution and terminal failure. With the guard, Laravel records a failed job with zero restoration calls, and the same worker retries and completes a valid ID-only job. The proof covers standalone jobs on a synthetic transport. Production enforcement and embedded workflow callbacks remain open.

The [standalone queue API](../src/queue.rs) now captures the active durable tenant revision, requires issuer-matched central authorization, and binds authenticated envelopes to a registry and queue. The public driver guard checks reservations before native restoration. A shared registry claim rejects duplicate dispatches and allows only a guarded retry of a settled handler error. The integration test covers tenant and central dispatch, raw injection, tampering, retries, replay after restart, and old-key overlap, cutoff, and revocation. It uses synthetic keys and a test transport. The [SQLite worker test](../tests/durable_admission/sqlite_workers.rs) now covers two Laravel workers sharing a real transport, listener checkpoints and retirement. [Setup and operational limits](../src/README.md#standalone-id-only-queue)

Run `cargo test --locked --test durable_admission queue::`.
