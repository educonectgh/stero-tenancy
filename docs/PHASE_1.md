# Phase 1 foundation evidence

26 December 2026 · private laboratory · awaiting owner review

The [specification](../SPEC.md) assigns fourteen functional rows to the foundation. The table identifies the implementation and the checks to review on the combined branch. It covers explicit, authorized execution and the exposed SQLite adapter only. Review and acceptance remain with the owner.

| Requirement | Behavior and negative control | Executable evidence |
| --- | --- | --- |
| TEN-01 | Central CRUD, list, retirement and persistence. Reject duplicate, stale, foreign and unauthorized changes. | [Registry](../tests/persistent_registry.rs) |
| TEN-02 | Application-defined school and domain keys enter an authorized scope. Wrong tenant or namespace fails. A model without a mapping fails to compile. | [Typed identity](../tests/typed_identity.rs), [contract](../src/model.rs) |
| TEN-03 | Integer, UUID and text keys retain type and namespace. A non-default native key column resolves. A text alias cannot take over another key. | [Model and route](../tests/typed_identity.rs), [persistence](../tests/persistent_registry.rs) |
| TEN-04 | All six generator forms, explicit supplied keys, bounded duplicate attempts and concurrent collision handling. | [Generation tests](../tests/persistent_registry.rs) |
| TEN-05 | Nested JSON fields retain types through update and reopen. Malformed or reserved input cannot mutate authority. Metadata is for nonsecret application fields. | [Profiles](../tests/persistent_registry.rs), [domain reservations](../tests/safety.rs) |
| TEN-07 | Normalize primary and additional names, reject concurrent duplicate claims, transfer with two checked revisions, remove on retirement. | [Domain claims](../tests/domains.rs) |
| TEN-08 | One primary column and separate aliases share a lookup and uniqueness boundary. Unknown returns empty and invalid names fail. | [Both storage forms](../tests/domains.rs) |
| CTX-02 | Explicit central and tenant selection, named handles, wrong issuer and unscoped denial. | [Authority](../tests/authority.rs), [SQLite](../tests/database_isolation.rs) |
| CTX-03 | Initialize by current ID or record. Check the exact revision and reauthorize. Reentry cannot revive a stale grant. | [Record refresh](../tests/typed_identity.rs), [same-tenant reentry](../tests/foundation.rs) |
| CTX-04 | Central can run A then B. A cannot enter B directly or elevate itself. Check return, error, timeout, cancellation and panic restoration. | [Scope transitions](../tests/foundation.rs), [closed parents](../tests/authority.rs) |
| CTX-09 | Ordered tenant and domain notifications with retirement as logical deletion. No success delivery on rollback. | [Lifecycle](../tests/lifecycle.rs), [delivery contract](../src/README.md#tenant-and-domain-notifications-ctx-09) |
| CTX-13 | Same-task siblings under one Laravel context retain separate keyed memo and trace markers. Raw task and blocking work start unscoped. | [Sibling tests](../tests/foundation.rs), [task migration](../tests/authority.rs) |
| OPS-15 | Fresh synthetic issuer, record and temporary store per fixture. Parallel instances survive peer panic and clean up independently. | [Helper](../tests/support/isolated.rs), [reset tests](../tests/safety.rs) |
| OPS-16 | Reject unsafe mappings, retain redacted denials and quarantine interrupted operations. No automatic expiry. | [Safety](../tests/safety.rs), [leases](../tests/durable_admission.rs), [recovery](../tests/recovery.rs) |

## Security boundaries and controls

- **SEC-01.** Three distinct 1,000-operation checks exercise [authority](../tests/authority.rs), [physical SQLite effects](../tests/database_isolation.rs) and [durable reads](../tests/durable_admission.rs). A and B use equal local IDs. The write test inspects the files independently after the operations. The durable test checks both drains through another registry handle. These are isolation checks, not throughput measurements.
- **SEC-02/03/04.** [HTTP policy](../tests/http_tenancy.rs), [scope failures](../tests/foundation.rs) and [resource ownership](../tests/database_isolation.rs) cover denial before protected work, restoration and stale handles. [Native hook control](../tests/native_database_hooks.rs) demonstrates that a raw transaction can commit despite the wrong scope. Keep raw handles private. No stream, worker or WebSocket propagation is advertised.
- **SEC-05/12.** [Independent authorities](../tests/durable_admission.rs) reject stale grants and operation handles without invalidation messages. [Domain transfer](../tests/domains.rs) invalidates a previously authorized grant. [Process termination](../tests/recovery.rs) checks that live work blocks maintenance, the pending write rolls back, the reviewed older leases are archived once and fresh work can resume. This only covers the [local guard protocol](adr/0005-offline-reconciliation.md).
- **SEC-11.** [Administration tests](../tests/safety.rs) check denied actor, operation and opaque target tags, sensitive-marker absence and bounded retention. The application must authenticate operators, authorize each target and retain external incident evidence. The buffer is process-local.

## Reproduction and review

On Linux use the committed [manifest](../Cargo.toml) and [lockfile](../Cargo.lock) with Laravel Rust 0.6.0, database-sqlite only, Tokio 1.54.1, rusqlite 0.43.0 and libsqlite3-sys 0.40.0. Local Rust 1.100.1 passed 73 tests including four compile-fail examples, formatting, Clippy and documentation with warnings denied. An isolated local comparison on 1.100.1 with the [original 0.4.0 manifest and lock](https://github.com/educonectgh/rust-tenancy-lab/tree/569cfa007fb45668ff668e2b677b25ca760cde52) also passed all 73 tests. Only 0.6.0 is pinned here.

```sh
cargo +1.99.0 test --locked
cargo +1.100.1 test --locked
cargo +1.100.1 fmt --check
cargo +1.100.1 clippy --locked --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo +1.100.1 doc --locked --no-deps
```

Check the exact head and Package CI results in the [acceptance PR](https://github.com/educonectgh/rust-tenancy-lab/pull/17). Earlier passing runs cover [framework compatibility](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52024792111), [events](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52024802080), [reconciliation](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52024811338) and [audit and test isolation](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52024916386).

Before sign-off, review the [ADRs](adr/), trusted file and operator assumptions, callback guarantees and residual risks. No online lease expiry, automatic uncertain-write replay, domain HTTP routing, shared-database enforcement, production migration or release is included. Recheck the merged tree before starting Phase 2.
