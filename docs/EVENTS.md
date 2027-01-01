# Tenancy events

Register listeners with Laravel Rust’s `Application::configure().with_events(...)`.
All 55 public events are available from `stero_tenancy::events`, including in
builds with every database driver disabled. Automatic delivery requires an
active Laravel application context. Standalone registry and execution calls
still work outside that context.

## Register listeners

Add the registration to your application builder. The example registers a
post-commit tenant listener and an execution listener that runs before
bootstrappers or the handler.

```rust
use laravel::{Application, event::Event};
use stero_tenancy::events::{TenancyInitialized, TenantCreated};

let app = Application::configure()
    .with_events(|events, _| {
        events.listen(async |event: Event<TenantCreated>| {
            println!("Tenant created at revision {}", event.revision);
        });
        events.listen(async |_: Event<TenancyInitialized>| {
            // Record an execution metric here.
        });
    })
    .create();
```

Use `events.listen` for these events. Registry pre-write and execution events
already dispatch immediately. Post-commit events are dispatched only after
the registry commits, including for listeners registered with
`listen_at_dispatch`.

## Registry changes

The standalone `SqliteRegistry` and framework-backed `NativeRegistry`
dispatch the following pairs through their supported write methods. In each
table cell, events run in the listed order when the operation reaches that
stage.

### Tenant records

| Registry operation | Before the write | After commit |
| --- | --- | --- |
| Explicit or generated tenant creation | `SavingTenant`, `CreatingTenant` | `TenantCreated`, `TenantSaved` |
| Replace tenant metadata | `SavingTenant`, `UpdatingTenant` | `TenantUpdated`, `TenantSaved` |
| Rotate tenant authority | `RotatingTenant` | `TenantRotated` |
| Retire a tenant | `RetiringTenant`, `DeletingTenant` | `TenantRetired`, `TenantDeleted` |

Tenant record events carry `tenant: TenantId` and `revision: i64`. The before
events carry the proposed revision, starting at 1 for creation. The
after events carry the persisted revision. Retirement is the registry’s
logical deletion. It deactivates the tenant and clears its domain bindings
while keeping a tombstone for its ID. `TenantDeleted` confirms that the
tombstone was committed. Physical deletion of tenant databases and other
resources has a separate lifecycle.

A pre-write listener can reject a proposed write by returning an error.
Register the following function with `events.listen(reject_reserved_tenant)`
inside `with_events`. This example applies an app-specific naming rule.

```rust
use laravel::event::Event;
use stero_tenancy::{TenantId, events::CreatingTenant};

async fn reject_reserved_tenant(event: Event<CreatingTenant>) -> laravel::Result<()> {
    let reserved: TenantId = "reserved".parse()?;
    if event.tenant == reserved {
        return Err(std::io::Error::other("this tenant ID is reserved").into());
    }
    Ok(())
}
```

### Domain bindings

| Change to a normalized domain | Before the write | After commit |
| --- | --- | --- |
| Add a binding | `SavingDomain`, `CreatingDomain` | `DomainCreated`, `DomainSaved` |
| Change owner or primary status | `SavingDomain`, `UpdatingDomain` | `DomainUpdated`, `DomainSaved` |
| Remove a binding | `DeletingDomain` | `DomainDeleted` |

The domain payload has `name: String`, `before: Option<DomainOwner>`,
and `after: Option<DomainOwner>`. Each owner has a typed `tenant` ID and a
`primary` flag. Creation has no previous owner. Deletion has no next
owner. An unchanged binding emits no events.

`replace_domains` emits changes for the affected bindings. `transfer_domain`
emits an update for the transferred name with both owners. It can also emit
updates for other bindings whose primary status changes. Retirement emits
domain deletion events along with the tenant events. Batches process the
tenant event pair first when present, then domain changes in lexical order
by normalized name, within each dispatch stage.

Register a listener like the following with `events.listen(domain_changed)`
to handle a transfer through `DomainUpdated`.

```rust
use laravel::event::Event;
use stero_tenancy::events::DomainUpdated;

async fn domain_changed(event: Event<DomainUpdated>) {
    if let (Some(previous), Some(current)) = (&event.before, &event.after) {
        if previous.tenant != current.tenant {
            // Handle the committed transfer from previous.tenant to current.tenant.
        }
    }
}
```

Fleet activation uses this same sequence when it publishes a tenant with
a domain. Tenant and domain proposals run before physical preparation or
personalization. A rejected binding prevents publication of both records. An
idempotent replay of an active claim emits nothing. Native pending tenant
publication creates a tenant without a domain and emits only the tenant
sequence for that registry change.

### Delivery and failures

- Before events run in the write path. Listener errors abort the operation,
  and a failed write or commit produces no after events. An earlier listener
  can still have seen the proposal. Keep irreversible side effects out of
  before listeners.
- A generated-ID collision can cause another attempt. Before events describe
  the attempts that reach dispatch. Creation after events describe the one
  committed record. An error from a listener does not trigger an ID retry.
- After events run after the registry commit and, for protected native
  writes, after release of the registry protection lock. Laravel reports
  failures from committed listeners without undoing the write. A listener
  failure can stop later listeners for the same event. Dispatch of the next
  event in the batch can still proceed.
- After events are best effort. A process crash can lose a notification,
  and concurrent batches may arrive out of commit order. Use durable
  application records for workflows that require reliable delivery. A
  listener failure alone is insufficient reason to replay a mutation.

## Database operations

| Operation | Before work | After confirmation |
| --- | --- | --- |
| Provision storage | `CreatingDatabase` | `DatabaseCreated` |
| Apply migrations | `MigratingDatabase` | `DatabaseMigrated` |
| Apply seeders | `SeedingDatabase` | `DatabaseSeeded` |
| Apply supported down steps | `RollingBackDatabase` | `DatabaseRolledBack` |
| Remove storage | `DeletingDatabase` | `DatabaseDeleted` |

Each event carries `tenant: TenantId` and `target: DatabaseTarget`.
`Registered` identifies the revision and optional durable operation UUID.
`Allocation` identifies a slot version. Neither grants access. A trusted
provisioner confirms structural work. Migration and seed confirmations
require an applied report with matching changes for that tenant.

- A preview, receipt replay, manual review or history compaction emits no
  database pair. A proposal may yield an empty report and no confirmation.
  A confirmed fresh run reports only the down and up steps it applied.
  Laravel Rust 0.7 file migrations remain forward-only.
- A proposal can veto work. Batch proposals run only for started targets.
  Follow the receipt protocol for failed or interrupted operations. A
  pending or unconfirmed receipt never certifies success.
- Recorded work dispatches success only after settlement. A listener failure
  cannot rewrite a receipt. Application-defined futures passed to
  `record_trusted_database_operation` retain receipt-only behavior because
  their return values provide no typed evidence of physical changes.
- Fleet cleanup can succeed when an allocation is already absent. A
  `DeletingDatabase` proposal can therefore settle without `DatabaseDeleted`.
  Custom Fleet provisioners should call `permit.confirm_deleted()` in
  `Provisioner::destroy` only after removing the owned database. The pool
  waits for successful settlement before notifying listeners.

## Fleet operations

| Operation | Before work | After confirmation |
| --- | --- | --- |
| Enter maintenance | — | `TenantMaintenanceModeEnabled` |
| Leave maintenance | — | `TenantMaintenanceModeDisabled` |
| Prepare a pending tenant | `CreatingPendingTenant` | `PendingTenantCreated` |
| Claim a prepared tenant | `PullingPendingTenant` | `PendingTenantPulled` |
| Create a storage link | `CreatingStorageSymlink` | `StorageSymlinkCreated` |
| Remove a storage link | `RemovingStorageSymlink` | `StorageSymlinkRemoved` |

Maintenance events carry the tenant ID and committed registry `revision`.
Repeated requests for the same state are silent. Pending and link events
carry the tenant ID and slot `version` at the observed stage. Readiness
confirms preparation. Recovery of a previously prepared slot skips creation
notifications. Publication confirms a pull.

For a native claim, `PullingPendingTenant`, `SavingTenant`, `CreatingTenant`
and the optional `MigratingDatabase` proposal run before personalization.
A veto leaves the same ready version available for retry. An interruption
during personalization still requires offline reconciliation. Tenant and pull
confirmations wait for publication.

Link notifications apply to the pool that manages filesystem links.
An ordinary proposal can reject a change. During mandatory purge a removal
listener failure is reported and cleanup continues. A persisted link intent
that matches the observed filesystem change can confirm an interrupted
operation without repeating the physical change.
Always use the registry and resource journals to determine recovery state.

## Resource synchronization

All seven events carry `kind`, `global_id` and `version`. The payload excludes
attributes, local row IDs, claims and credentials.

| Event | Additional fields | Committed fact |
|---|---|---|
| `SyncedResourceSaved` | `action`, `source` | A permitted mutation committed its journal row. The source is absent for central changes. Actions are create, update, attach, detach, delete, restore and purge. |
| `CentralResourceAttachedToTenant` | `tenant`, `revision` | The resource mapping was attached at this tenant revision. |
| `CentralResourceDetachedFromTenant` | `tenant`, `revision` | The resource mapping was detached at this tenant revision. Destination removal is confirmed separately. |
| `SyncMasterDeleted` | `force` | The central master was soft deleted (`false`) or purged (`true`). |
| `SyncMasterRestored` | | A soft-deleted master was restored. |
| `SyncedResourceSavedInForeignDatabase` | `tenant`, `revision` | The destination acknowledged that version. Queued delivery also settled the durable claim. A manual acknowledgment is the application's assertion that it applied the change. |
| `SyncedResourceDeleted` | `tenant`, `revision`, `force` | A deletion committed at the origin or was acknowledged by a destination. Tenant and revision are absent for a central origin. Acknowledged purge and detach removal both carry `force = true`. |

The pinned Stancl v4 model trait distinguishes master deletion from deletion
of any syncable resource, and its detach listener force-deletes the tenant
copy. Stero emits one deletion observation per committed origin or acknowledged
destination and uses the application's existing projection callback to apply
destination changes. Purging a master still requires a central mutation after
soft deletion. [Stancl v4 model trait](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/ResourceSyncing/ResourceSyncing.php) · [Stancl v4 detach listener](https://github.com/archtechx/tenancy/blob/0b3ab816a0d32783e4a59768b637ceb4a19863fd/src/ResourceSyncing/Listeners/DeleteResourceInTenant.php)

Dispatch starts after commit. On mutation, `SyncedResourceSaved` comes first,
then the specific event and any origin deletion observation. At the destination,
the existing foreign acknowledgment comes before any deletion observation.
Never feed destination observations back into `propagate`. A denied change,
stale version, rollback, duplicate delivery, failed application or uncertain
claim produces no success notification for that operation. Listener failures
are reported after commit. Recovery still uses the journal and claims.

## Tenant execution

All eight execution events carry `tenant: TenantId`. They dispatch at the
execution boundary independently of database transactions.

| Stage | Event | Scope and timing |
| --- | --- | --- |
| Begin initialization | `InitializingTenancy` | An authorized tenant scope is active. Durable execution has acquired its lease. |
| Confirm scope | `TenancyInitialized` | Tenant scope has passed a freshness check. Bootstrap and the handler follow. |
| Start the pipeline | `BootstrappingTenancy` | Before pipeline bootstrapper activation. |
| Complete bootstrap | `TenancyBootstrapped` | After successful pipeline bootstrap and before the handler. |
| Begin teardown | `EndingTenancy` | In tenant scope, before pipeline cleanup when a pipeline is active. |
| Begin central restoration | `RevertingToCentralContext` | In tenant scope when restoration to an authorized central parent can proceed. |
| Confirm central restoration | `RevertedToCentralContext` | After cleanup and restoration to that central parent. |
| End execution | `TenancyEnded` | In the restored parent scope, or outside tenant scope for a top-level execution. Durable execution has attempted lease settlement by this point. |

Direct execution skips both bootstrap events. A pipeline adds them within
the same execution sequence. Durable execution emits one sequence and
starts initialization only after successful lease acquisition. Failed
admission emits no initialization events. The central restoration pair is
specific to an authorized central parent. Returning to an outer tenant
scope does not emit that pair.

An initialization or bootstrap listener error prevents the handler from
running. When teardown is reached, returned errors from its listeners are
best effort and preserve cleanup and lease settlement. A failed execution
can end after only part of the sequence has run. On cancellation or panic,
synchronous cleanup still runs where the scope and pipeline guards own it.
Async teardown notifications and lease settlement cannot be guaranteed on
those paths. Keep cleanup in the execution and resource lifecycle.

Event payloads are observations. Any scoped resource access in a listener
still requires the appropriate authorization and a fresh scope.

See the [registration doctest](../src/events.rs), the
[lifecycle and registry tests](../tests/events.rs), and the
[creation tests](../tests/support/registry_creation_events.rs) for
executable examples.
