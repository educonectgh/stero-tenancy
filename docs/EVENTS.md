# Tenancy events

Register listeners with Laravel Rust’s `Application::configure().with_events(...)`.
The event payloads are available from `stero_tenancy::events`, including in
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

The domain payload has `domain: String`, `before: Option<DomainOwner>`,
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

These tables cover registry writes that use the event dispatch path.
Fleet provisioning can activate domain bindings through a separate path.
That activation currently emits no domain events.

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
