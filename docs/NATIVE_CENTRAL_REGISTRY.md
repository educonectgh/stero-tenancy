# Native central registry (experimental)

See [durable authority review and readiness gates](DURABLE_AUTHORITY_READINESS.md)
for the separate staged migration experiment and the outstanding release hold.

This foundation stores canonical tenant identities, metadata, revisions, tombstones and domain ownership through a dedicated Laravel database connection. The supported native driver selections are SQLite, PostgreSQL, MySQL and MariaDB (with their corresponding crate features enabled). All drivers use the published schema. Parameter binding, target checks and schema inspection use driver-specific SQL. The marker-row write serializes compliant writers inside a transaction. Canonical IDs are stored in full and checked against an indexed digest, not inferred from database collation.

Both the native and legacy SQLite registries implement the sealed
`persistent_registry::CentralRegistry` persistence contract. This interface
does not confer execution authority or select a storage backend.
Fresh applications use protected V5 admission through the generated provider.
V1–V4 stores remain inspection targets. Existing SQLite applications must
keep their original authority until a separate transition is approved.
See [ADR-007](adr/0007-driver-independent-durable-contracts.md).

The next lifecycle increment uses the same `with_observer` callback
contract as the legacy registry: `Before` describes proposed mutations
and `Committed` is emitted through native transaction after-commit
callbacks. Install a trusted observer per writer handle before sharing it;
it must not block, panic, reenter the registry or perform external effects.
Rollback does not publish committed notifications. These callbacks are
not durable delivery, invalidation authority or a replacement for atomic
revision checks. Denied and uncertain administrative attempts are recorded
in the existing bounded issuer-local redacted audit, not in a durable log.
Existing active/tombstone status remains unchanged.

## Internal application runtime

The internal Phase 3 provider takes the central connection, protection
settings, target inventory and trusted tenant IDs. It opens the protected
V5 registry, checks active enrollment and builds the issuer and admission
handle privately. The provider rejects competing central configuration
and installation bindings. Laravel builds its report singleton
on a separate task, so the catalog opens under an explicit central grant
inside that task. A command still needs its exact operator, tenant and
argument permission. An HTTP request still needs a policy decision.

The built-in lab directory resolves registered domains and typed ID columns.
It rejects unsupported hints and projections. Custom directories must retain
their own binding checks and supply the authoritative revision. The gateway
checks that revision before policy, repeats resolution and consumes the
original observation through durable admission. Bootstrappers and handlers
run inside the lease.

The queue fixture provisions replay, uniqueness, projection and listener checkpoint
tables with the schema owner before granting the restricted writer access.
These tables are internal fixture setup and are absent from the public
installer. A dedicated SQLite file holds transport messages. The worker
checks the signed store and revision, reopens tenant scope on each attempt
and requires settled operations before retry. A central job uses a central
grant. The projection listener checks destination policy and revision,
claims the version centrally and runs the tenant callback under the worker
lifecycle pipeline. It acknowledges the claim after tenant cleanup.
Unconfirmed work remains quarantined.

The fleet console accepts a trusted manifest and a set of published
allocations, each pinned to a revision and stable operation ID. It verifies
the selection, operator permissions and allocations before starting work.
Each allocation retains its own drain and receipt. A batch has no shared
transaction. The internal migration binding rejects pending, preview and
destructive requests.

## V5 admission experiment

Use a new disposable central store, the six published migration templates
and existing dedicated tenant databases with stable, exclusive ownership.
Do not use production data or an authoritative legacy tenant inventory.

1. In matching central scope, call `StoreFormat::Admission.initialize`
   once with the typed central configuration and trusted target inventory.
   Use `StoreFormat::Admission.open` for subsequent opens. Both verify the native
   schema. V5 reuses V4's tables with a distinct marker so an old staging
   client cannot import shadow records or reopen it. Never change a marker.
2. Hold the registry in an `Arc`. Bind `durable::NativeAdmission::new`
   to that exact handle and its local issuer in central scope. Activate
   the local tenant identities through trusted bootstrap. Build the
   catalog with `TenantDatabases::sqlite_native` for reads or
   `sqlite_native_writable` for writes. Rebuild after revision changes.
3. Observe the tenant through the admission handle before checking
   application policy. Only on approval call `authorize` on that handle
   with the original candidate. Consume the grant with `run_durable_tenant`.
   Use the catalog's guarded connection for each operation.
4. If admission or settlement fails, inspect the central records, leases
   and receipts. Stop affected work and follow [offline recovery](#v5-offline-recovery).
   Legacy installations need no schema or configuration change.

### V5 offline recovery

Use one Linux application host with a trusted local filesystem and a single
[protection directory](#protected-startup-and-writes) per store. All application,
command and queue processes must cooperate. V5 initialization creates a
store-specific guard beside the journal. Admission and trusted effects retain
the shared [worker lock](adr/0005-offline-reconciliation.md) until process exit.
The limit of 256 participating stores per process includes legacy stores.
Missing guards, including older experimental targets without one, require
offline review. Never recreate the guard, mix worker versions, replace files
or share this protocol across hosts or network mounts.

1. Stop ingress and retry dispatch. Inspect the journal first. Resolve any
   uncertain central commit through the existing protected recovery procedure.
   Rotate or retire tenants with abandoned leases. Stop **all** participating
   processes, including idle ones. Use a separate administration process with
   the matching central grant, without constructing an admission handle.
2. Authorize the operator for each target. Independently inspect database
   sessions, physical resources and external effects. A local lock cannot
   prove that server work has ended. Keep quarantine if anything is unknown.
   Retain positive operator and evidence references in the incident record.
3. Call `reconcile_stopped_workers` with the current revision and
   `Reconciliation` only after every old lease is accounted for. A current
   lease refuses the entire operation. The protection directory retains
   `review-*` files with the lease set or provisioning decision. Protect
   these private records. They document intent before mutation. After a
   lost acknowledgement, inspect the journal and reread central state.
4. Inspect `database_events` for pending and unconfirmed operations. On a
   drained revision, `review_database_event` records evidence for applied
   or no-effect outcomes. Applied IDs replay without executing. No-effect
   IDs remain consumed. New work needs separate authorization and a new ID.
5. For unpublished work, compare `pending_tenants` to the physical allocation.
   `reconcile_pending` moves interrupted preparation or personalization to
   failed. Use the ordinary binding-checked `prune` after recovery. Mark
   interrupted cleaning complete only after independently verifying absence.
   No review publishes a tenant or authorizes another physical attempt.
6. Recheck drain status, receipts, tombstones and maintenance. End maintenance
   explicitly when safe. Reopen the enrolled store, rebuild catalogs and
   authorize fresh grants before resuming traffic.

Run the [admission fixture](../src/persistent_registry/native/admission_tests.rs)
with `cargo test --locked --all-features --lib native_sqlite_admission`.
For each matching server use a fresh loopback `tenancy_native_admission`
database and the account and port variables in Verification. Run each
command separately against its own engine.

```sh
cargo test --locked --all-features --lib native_postgres_admission -- --ignored
cargo test --locked --all-features --lib native_mysql_admission -- --ignored
cargo test --locked --all-features --lib native_mariadb_admission -- --ignored
```

By default these tests use SQLite tenant files. Run
`bash tests/support/native_admission.sh` with local Podman images for
PostgreSQL 18.7, MySQL 9.7.4.1 and MariaDB 12.3.4 to test each central
driver with all four dedicated tenant drivers. The script uses disposable
loopback servers, restricted runtime users and synthetic data.

Server bindings are internal. Provide stable trusted endpoints, distinct
databases, distinct restricted runtime logins and immutable assignments.
The fixture grants only SELECT and UPDATE on the tenant records table.
Pool initialization checks database and login identity. PostgreSQL checks
role membership, administrative flags and creation privileges. MySQL and
MariaDB check the server flavor, active role and visible grants.
Operators still control role changes, aliases and placement across catalogs.
Queue, HTTP and console provider selection remain unchanged.

## V5 provisioning

In matching central scope, open `persistent_registry::fleet::NativePool`
with the same `NativeAdmission` and either `SqliteFiles::native` or a
`database::NativeServer` wrapping a provisioner created with
`database::NativePostgresProvisioner::native` or
`database::NativeMySqlProvisioner::native`. Use those aliases in native type
annotations under the respective `postgres` and `mysql` features, with or
without `sqlite`. The generic provisioner types default to `SqliteRegistry`
when `sqlite` is enabled and require a registry type argument in server-only
type annotations. A server backend binds one immutable allocation.
Use a dedicated admin connection and a preconfigured restricted login.
The host remains responsible for granting application table privileges.

1. Call `replenish` with a fresh tenant ID and stable request UUID per slot.
   Repeating the same ready request returns the slot without reseeding.
   After restart, reopen the same binding and use `ready` to find its slots.
2. Use `claim` for a prepared template or `claim_migrated` for a server
   allocation requiring initial migrations. Only the exact ready revision
   can be claimed. The registry publishes the tenant and completes the
   allocation in one protected transaction after initialization succeeds.
   Application authorization is still required.
3. Use `prune` on an idle slot or a confirmed failed attempt. The backend
   checks ownership before removal. Inspect `pending_tenants` for retained
   history. Preparing, personalizing and cleaning stages can indicate a
   worker still in flight. They cannot be reclaimed on timeout or restart.
4. For a published allocation use ordinary registry maintenance and
   retirement. Pass the exact revision and a stable operation UUID to
   `migrate` or `delete_retired`. Existing drain checks and receipts guard
   both operations. Replaying a successful UUID skips the physical effect.

## Native V2 lease experiment (roadmap step 3)

For fresh disposable stores only, review and apply
`templates/create_native_leases.rs` alongside the existing
native central migrations. Use `StoreFormat::Leases.initialize`
and `StoreFormat::Leases.open` explicitly. A V1 marker cannot open as V2, even
if the extra table has been added. V2 cannot open via V1 entry points.
Initialization requires all four tables to be empty. No version change,
reuse of an existing store, automatic migration, or fallback is provided.

The private execution/operation lease operations acquire the same
transactional marker lock as lifecycle mutations; verify actual
database target, store, issuer, tenant and revision; and require an exact
live parent token for operation admission. Rotation denies subsequent
old work and blocks replacement admission until all older leases are
settled. A lost/canceled call does not release a lease, and no lease
expires. Central `drain_status` is observational only. The design
deliberately does not expose native protected runtime admission until
fleet, receipts, reconciliation and provider integration are available.
Physical resource fencing, durable worker recovery and actual-driver
proof remain required; do not use a staged V2 store as a production
authority or substitute it for an existing legacy registry.

Run the private backend fixtures from the full checkout:

```sh
cargo test --locked --all-features --lib native_sqlite_leases
cargo test --locked --all-features --lib native_sqlite_v1_cannot_be_adopted
```

For the three matching server engines, create a fresh disposable loopback
database named `tenancy_native_leases` with the isolated test account
and environment described below, then run separately:

```sh
cargo test --locked --all-features --lib native_postgres_leases -- --ignored
cargo test --locked --all-features --lib native_mysql_leases -- --ignored
cargo test --locked --all-features --lib native_mariadb_leases -- --ignored
```

The fixtures exercise two independently bound issuers/pools, exact parent
and revision checks, rotation races, stale-operation drain, token replay,
and retention after cancellation and reopening. They require compilation
and actual driver execution; no test success is implied by adding them.

## Native V3 fleet staging (partial roadmap step 4)

Apply the additional `create_native_fleet.rs` migration only to a fresh,
dedicated disposable native store, and explicitly use
`StoreFormat::Fleet.initialize` / `StoreFormat::Fleet.open`. Older marker versions do
not open as V3. A pending identity reservation binds the complete typed
identity, exact request ID, profile and a nonsecret immutable placement
digest. It is not an active tenant or a provisioned resource. Cancelled
reservations retain the identity and request tombstone. Central maintenance
changes rotate the active record, fencing earlier work. No bypass is
accepted by this staging backend; no physical provisioning, activation
or cleanup is performed by these methods. Do not use the staging schema
as a production registry or mix it with the legacy authoritative store.

For the actual driver fixtures, follow the same isolation requirements
as above, with a fresh disposable server database named
`tenancy_native_fleet` on each matching engine:

```sh
cargo test --locked --all-features --lib native_sqlite_fleet
cargo test --locked --all-features --lib native_postgres_fleet -- --ignored
cargo test --locked --all-features --lib native_mysql_fleet -- --ignored
cargo test --locked --all-features --lib native_mariadb_fleet -- --ignored
```

These test exact replay, concurrent reservation, tombstone retention,
wrong-version refusal, maintenance admission/rotation and reopening.
External placement, pool/cleanup, receipts and operational recovery
remain separate gates.

## Native V4 receipt staging (partial roadmap step 5)

The additional `create_native_receipts.rs` template requires a fresh
disposable native store explicitly initialized/opened with
`StoreFormat::Receipts.initialize` / `StoreFormat::Receipts.open`. It does not upgrade
an existing marker. `record_trusted_database_operation` is an experimental
central boundary for a trusted, lazy application effect that verifies its
own physical target. It commits a pending receipt before polling the
effect, refuses conflicting operation IDs or outstanding leases, catches
only positively acknowledged outcomes, and never retries unresolved work.
Pending or unconfirmed receipts deny native admissions and revision
mutations. Replays of the exact succeeded operation do not poll the
effect again. The acknowledgement is not independent proof that storage
was physically changed; native resource adapters still need integration.

Read `database_events` in matching central scope after a restart.
V4 staging retains uncertain outcomes. Only a separately enrolled V5
store supports [single-host offline review](#v5-offline-recovery).

Run these new fixtures with disposable data only. For server tests create
a fresh loopback database named `tenancy_native_receipts` with the same
isolated test account/environment requirements as above:

```sh
cargo test --locked --all-features --lib native_sqlite_receipts
cargo test --locked --all-features --lib native_postgres_receipts -- --ignored
cargo test --locked --all-features --lib native_mysql_receipts -- --ignored
cargo test --locked --all-features --lib native_mariadb_receipts -- --ignored
```

These cover receipt admission exclusion, exact replay, uncertain failures,
cancelled effect retention, independent issuer/pool observation and restart.
They simulate effects; they do not verify actual physical provisioning,
migration or destructive changes.

## Setup and boundaries

- Publish the central migration templates directly in `database/migrations/`
  and review them before applying them with Laravel's ordinary `migrate` on
  the dedicated central connection. The `tenant/` subdirectory is excluded
  by Laravel 0.7.0's nonrecursive migration discovery. Do not apply the central
  set to tenant databases or adopt existing tables.
- Under explicit central authority, use `StoreFormat::Identity.initialize` once against empty migrated tables, and `StoreFormat::Identity.open` to reopen. Neither operation runs DDL.
- Pass `(&protection, &verifier, &central_config, &tenant_configs)` to either constructor. Supply the complete trusted tenant target inventory, using an empty slice only when there are no tenant targets. Rebuild the registry when the inventory changes. The registry opens its own pool and checks the actual target inside each transaction. Configuration cannot discover undeclared targets or revoke grants.
- Provide distinct database names and logins for tenant and central stores. The inspection connection requires ownership of public registry tables on PostgreSQL. MySQL and MariaDB require InnoDB and direct database-wide TRIGGER visibility for the inspector. Keep these privileges confined to the dedicated registry database.
- For SQLite provision an existing owner-only file (0600) in a private directory (0700) using an absolute canonical path. Run untrusted tenant processes under separate Unix accounts. File permissions cannot isolate code running under the owner UID.
- Restrict database credentials and writes to the registry owner. Do not directly mutate these tables. The marker is not a substitute for connection isolation or authorization.
- This API is experimental and opt-in. It does **not** replace the existing SQLite durable authority, nor is it selected automatically by the provider. Durable leases, receipts, provisioning/fleet state, worker fencing, recovery and migration of existing authoritative data must be ported and verified before native central storage becomes a complete production backend. The installer and existing runtime continue to use their existing authority boundaries.

## Public table names and registry identity

- `tenants`: application records keyed by a string `id`.
- `domains`: application records with a stable `id`, unique `domain` and
  `tenant_id` referencing `tenants.id`.
- `tenancy_revisions`: canonical typed identity encoding, indexed identity digest,
  metadata, revision, and active/retired flag.
- `tenancy_domain_order`: protected approval and ordering for each bound host.
  Generated installations reference `domains.domain` and `tenancy_revisions.identity_hash`.
  Standalone registry experiments have no application tables.
- `tenancy_meta`: singleton row (primary key 1), stable store UUID,
  schema version, and monotonically increasing write serial. Each compliant
  write locks/increments this row inside the same transaction, fencing
  concurrent registry writers across pools. The UUID distinguishes revisions
  from different stores. The migration creates the table **empty**; only
  explicitly authorized `StoreFormat::Identity.initialize` can mint the marker.

### Required, package-owned metadata — do not edit

`tenancy_meta` is intentionally visible in the central schema, but it is
**internal and required**. Application developers must never insert, update,
delete, seed, truncate, rename, drop, or alter this table or its migration,
reset the serial, regenerate the store identity, or map it to an application
model. The package alone controls its lifecycle. Only authorized operators
may inspect it read-only or preserve it in an approved backup. Package
upgrades and recovery require explicitly reviewed migrations/procedures.

#### Protected startup and writes

Import `persistent_registry::native::StoreFormat` for administrative work.
Pass `&NativeProtection` first to both `initialize` and `open`. Provision exactly one independent
slot for each new store. Configure every worker with the same absolute
canonical path on a trusted local Unix filesystem. The directory belongs
to a dedicated package account, outside SQL backups and the database
administrator's write boundary. Protect its ancestors from replacement.
Only use a filesystem that supports process-wide advisory locking,
atomic rename and directory fsync. Keep this experiment on one host.
Do not use independent local slots for workers on different hosts.

1. Run the six published migrations on an empty, isolated V4 or V5
   target. Only the explicit central initializer may insert a marker.
2. Create `NativeProtection::provision(path, writer)?` once at an unused
   path. Use `None` for SQLite or `Some(restricted_connection)` on servers.
   Call `StoreFormat::Receipts.initialize` for V4 under a central grant.
   The V5 experiment requires its own empty target and its own slot.
3. For subsequent V4 inspection load `NativeProtection::load(path, writer)?`.
   In a separate administrative process under the matching central grant,
   call `StoreFormat::Receipts.open(&protection, &verifier, &central, &targets).await?`.
   Pass the typed central connection and complete trusted tenant inventory,
   including templates. Stop on any error. No provider registration or
   automatic enrollment is involved.
4. Keep prior installations and evidence intact. An enrolled store with a
   missing or corrupt journal, or a pre-journal store, requires separate
   offline review. Never enroll by copying the current SQL marker.

The package checks the target, UUID, exact version, serial and recovery
epoch on each protected operation. It serializes local participants with
an exclusive journal lock, then locks the SQL marker for writes. After
checking the mutation and before SQL commit, it records a pending operation
ID and next serial in the journal. The transition ID combines the external
recovery epoch with the store UUID, version and serial written in the same
SQL transaction as the work. It identifies a guarded transition, not its
business payload. No new column or migration is required. Success confirms
that serial. A process
exit, cancellation or lost reply in that window blocks subsequent operations.
An ordinary transaction failure before reservation leaves the confirmed
record intact. A busy lock denies the call without declaring corruption.

#### Credentials

Keep inspection and migration credentials inside trusted bootstrap. Never
give them or the package writer secret to tenants, application code or
reporting users. Give inspectors who only view metadata SELECT only.
On SQLite enforce the UID boundary for the database, WAL, journal and
backups. Code running as the same user can modify those files.

Server runtime connections must use the same engine, host, port and
database as inspection and a separate login. Grant SELECT and UPDATE
of **serial only** on `tenancy_meta`, and required DML separately on
the other package tables. No metadata INSERT, DELETE, DDL, trigger or
grant options. On PostgreSQL revoke database TEMP from PUBLIC in the
dedicated fixture and avoid role memberships and public schema CREATE.
On MySQL and MariaDB use direct table and column grants, no active roles,
global or schema-wide grants. Verify the effective privileges separately.
See [fixture grants](../tests/support/native_writer.rs).
The database cannot distinguish code sharing a writer password. A
principal controlling both trust domains, an edit reversed before any
observation, or altered tenant data with an identical marker is outside
this protection. Preserve independent audit and backup evidence.

#### Incident recovery

Stop traffic, fence all workers and preserve both stores. Inspect
`protection.incident(&verifier)` in authorized central scope. Reconcile
the database, operation outcomes, revisions, tombstones, domains,
reservations, receipts, maintenance and leases against independent
records. A matching serial alone cannot establish which work committed.
Do not replay uncertain effects or release leases on timeout.

Only after offline review, supply the exact incident and independently
proven serial to `protection.reconcile(&verifier, &owner, &inventory,
&incident, proven_serial)`. The package checks the schema and live marker,
requires the confirmed predecessor or reserved successor, archives the
incident and changes the epoch. Reopen explicitly after verifying startup.
Stale handles stay fenced. This procedure cannot lower a confirmed serial,
clear a pending receipt, rewrite SQL, or authorize an older backup.
Missing evidence or an unresolved enrollment without a marker stays blocked.

After central migration the application’s authorized `tenancy:install`
initializes an empty V5 registry or verifies the enrolled store. A failed
open cannot authorize initialization. Only the standalone field adapter
needs `tenancy_fields`. Existing SQLite durable tables retain their names.

## Application records and upgrades from alpha.2

Only `tenants` and `domains` are application-owned. Keep the generated keys
and add fields and indexes in the create closures before the first migration,
or use subsequent Laravel migrations. All other tenancy tables and migration
bodies are package-owned. Keep registry credentials out of application models.

Parse `tenants.id` as an unnamespaced text `TenantId` even when the value is a UUID or ULID.
Authorized creation reuses the matching tenant or inserts its ID. Verified
binding reuses a matching domain or inserts the hostname and tenant key.
For required business fields without defaults, populate those rows first.
Application writes alone grant no access. Domain resolution checks the
normalized host against both application tables and the approved identity.
A mismatch fails closed. Enforce membership and admission before accessing data.

Use `transfer_domain` to move an approved hostname. The same transaction
updates `domains.tenant_id` and its approval, preserving `domains.id` and
business fields. Revocation removes the approval and retains application
data. Before rebinding a revoked name to another tenant, reconcile the
unapproved application row. Do not modify the protected tables manually.
Grant the registry writer SELECT and INSERT on both application tables,
UPDATE on `domains.tenant_id` and PostgreSQL USAGE on the domain ID sequence.
Restrict application writes to business columns where possible.
Both tenant key columns are `VARCHAR(36)`. A change of generator format requires no column change.

For an initialized alpha.2 store with protected `tenants` and `domains`:

1. Stop all writers and workers. Back up and restore-test the database,
   migration ledger and protection journal together. Inventory custom columns,
   grants, referencing keys, revisions, retired records and ordered host ownership.
   Continue only for unnamespaced text keys up to 36 characters. Typed UUID,
   ULID, integer, namespaced or longer keys require a separate reviewed migration.
   Do not truncate or stringify them in place. The registry digest includes the
   identity kind and namespace.
2. In a reviewed forward migration, rename the original tables in place to
   `tenancy_revisions` and `tenancy_domain_order` respectively.
   Verify all inbound keys, including leases, pending allocations and receipts.
   Reapply restricted writer grants on the new names. Keep the marker and
   journal unchanged. Never rerun enrollment or replay applied migration files.
3. Create the application tables in that forward migration. Backfill
   text IDs from the authorized registry inventory, matching each domain by
   its original owner digest. Stop on key-type conflicts or duplicate hosts.
   Copy any business columns to the application tables and verify values before
   removing extras from the protected schema. Preserve retired records without
   reactivating them. After backfill add a restrictive foreign key from
   `tenancy_domain_order.domain` to `domains.domain`. On SQLite rebuild the
   ordering table with both foreign keys and verify `PRAGMA foreign_key_check`.
   Keep an archival copy of the original tables.
4. Compare every identity, revision, status and ordered host list against the
   snapshot. Reopen the existing registry and verify authorized resolution and
   denial before restoring traffic. On failure restore the matched backup.
   Keep the existing migration ledger. The installer rejects old migration
   bodies, so maintain this upgrade explicitly.

## Compatibility with previously published migration files

Earlier native migrations used `tenancy_native_meta`,
`tenancy_native_tenants`, and `tenancy_native_domains`. The installer
preserves rather than overwrites prior files, and refuses the old paths or
changed package migration bodies. Laravel identifies migrations by filename. New installs use stable timestamped names.
Keep applied numbered files and ledger entries unchanged. If any numbered files
remain, the installer stops before publishing a second set. For a confirmed
unapplied installation, archive the numbered files outside the migration
directory before reinstalling and reapply any reviewed business fields. New templates reject
existing legacy or overlapping registry tables before their DDL; opening or
initializing a native registry rejects old or mixed layouts. There is no
fallback to the old names and no automatic data migration.

See [existing installs](../installer/README.md#existing-installs) for
unapplied files. For any applied/uncertain installation, stop and inventory
the original migration ledger, all three tables, constraints, rows,
ownership and marker under exclusive maintenance. Preserve the originals,
including the store UUID, version, serial, canonical identity/revision,
domain ownership/order and tombstones. Any renaming of an initialized
registry requires a new explicitly reviewed forward migration (including
foreign key validation and recovery on the actual engine), not a fresh
schema or an edit to previously applied migrations. MySQL/MariaDB DDL can
partially commit; inspect any interrupted changes before proceeding.

The earliest PR #59 draft also omitted `domain_order`. For an explicitly
inspected, empty, exclusively owned, uninitialized **canonical-name** staging
schema only, the legacy regression fixture demonstrates an additive
`domain_order` column and unique `(identity_hash, domain_order)` index via
Laravel. Incomplete columns/constraints fail before the marker is written.
Populated schemas must use a separate reviewed data migration. Do not blindly
apply this additive change to earlier native layouts.

## Verification

Run `cargo test --locked --all-features --test native_registry` for the local SQLite fixture. For each server driver, create a new empty disposable loopback database named `tenancy_native_registry`, with an isolated `tenancy_native` account. Create a second login `tenancy_writer` with no inherited privileges and allow the isolated fixture owner to grant per-table rights in these databases. PostgreSQL fixtures must revoke TEMP from PUBLIC. Set `TENANCY_NATIVE_WRITER_PASSWORD`, `TENANCY_NATIVE_TEST_PASSWORD` and the appropriate port (`TENANCY_NATIVE_POSTGRES_PORT` or `TENANCY_NATIVE_MYSQL_PORT`). Run these tests separately against the matching engine, never production:

- `cargo test --locked --all-features --test native_registry native_postgres_registry -- --ignored --exact`
- `cargo test --locked --all-features --test native_registry native_mysql_registry -- --ignored --exact`
- `cargo test --locked --all-features --test native_registry native_mariadb_registry -- --ignored --exact`

Fixtures exercise explicit initialization, reopen, authority denial, typed identity separation, collisions, domain conflicts and atomic transfer, stale revisions, concurrent updates and tombstone retention. They also run the shared persistence contract fixture used by the legacy SQLite registry. The server fixtures are explicitly ignored by default to avoid touching external databases.

The fresh fixtures also attempt a serial rollback, schema-version change,
extra singleton row, store ID replacement and marker removal using disposable data, checking
denial/handle quarantine, rollback of the rejected write, and refusal to
reinitialize a nonempty store. A SQLite fixture simulates an unauthorized
trigger changing metadata during a tenant write and verifies transaction
rollback. Never perform these test mutations on an application database.

The same fixtures now also check concurrent duplicate creation and domain
ownership, and deny tenant-scoped or foreign-issuer access. The default tests
include a fresh SQLite legacy upgrade. For each server, create a **second**
new empty disposable loopback database named `tenancy_native_registry_legacy`
with the same isolated test account, then run the matching legacy test:

- `cargo test --locked --all-features --test native_registry native_postgres_legacy_upgrade -- --ignored --exact`
- `cargo test --locked --all-features --test native_registry native_mysql_legacy_upgrade -- --ignored --exact`
- `cargo test --locked --all-features --test native_registry native_mariadb_legacy_upgrade -- --ignored --exact`

### Protected staging and published migrations

Run in a disposable local checkout. The installer tests create a fresh
Laravel app, publish twice, run ordinary central migration twice, check
the three core ledger entries and absence of optional tables, initialize V4, reopen the named central target,
and launch independent processes for concurrent writes and quarantine.
Keep the V1 registry fixture separate.

```sh
cargo test --locked --all-features --lib native_sqlite_
cargo test --locked --all-features --test native_registry
cargo test --locked --features installer --test install published_sqlite_v4
```

For each isolated loopback server, prepare **new empty** databases with
the same restricted fixture logins as above. Use the prefix
`tenancy_native_` with each of `published`, `registry`, `registry_legacy`,
`leases`, `fleet`, `receipts`, `admission` and `import`. Set the passwords
and corresponding port above. Run each command once per fresh fixture.
Switch the MySQL port variable to the MariaDB instance before that run.

```sh
check_native_driver() {
    cargo test --locked --all-features --test native_registry --lib "native_${1}_" -- --ignored --test-threads=1 &&
    cargo test --locked --features installer --test install "published_${1}_v4" -- --ignored --exact
}
check_native_driver postgres
check_native_driver mysql
# Set TENANCY_NATIVE_MYSQL_PORT to the disposable MariaDB port first.
check_native_driver mariadb
```

## Independent review gates

- Verify fresh and legacy schema migrations, metadata/identity constraints,
  canonical domain equality/collation and atomic ownership change on all
  four actual engines. SQL Server is not available in pinned Laravel Rust 0.7.0.
- Verify concurrent initialization and mutation across independent connection
  pools/processes, stale revisions, cross-store replay and rollback following
  contention, cancellation and failure. Confirm marker locking is effective
  under each engine's real isolation and transactional storage settings.
- Prove the central connection is physically isolated from tenant credentials
  and tenant targets; test unauthorized database access, not merely scope.
- Separately evaluate performance and availability of the serialized write
  lock, schema/constraint validation, database privilege requirements,
  and durable authority/fleet integration before production readiness.
- Initialization and reopen require primary keys, the owner/order unique
  index, the ownership foreign key and InnoDB on MySQL/MariaDB. These checks
  do not validate every column constraint, collation or database privilege.
  Review the physical layout and grants independently before use.
