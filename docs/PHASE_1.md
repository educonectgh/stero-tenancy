# Phase 1 foundation evidence

27 December 2026 · private laboratory

## Owner sign-off

On 27 December 2026 the project owner approved Phase 1 for the single-host Linux/SQLite lab at `01b771eef3f3f8b3b19f7652aec240230a625e81`. The owner accepted the use of trusted, stable local files, the registry startup validation limits, and the offline reconciliation procedure. Reconciliation requires stopping all participating durable worker processes, verifying earlier effects, and recording the operator and evidence references before archiving old leases. See the [offline reconciliation ADR](adr/0005-offline-reconciliation.md) and the [post-merge results](#post-merge-verification).

The [specification](../SPEC.md) assigns fourteen functional rows to the foundation. The table identifies the implementation and checks for explicit, authorized execution and the exposed SQLite adapter.

All rows below are mandatory Phase 1 requirements. The result applies to the SQLite lab configuration and locked test command recorded below. Run an individual listed case with `cargo test --locked <case> -- --exact`. Doctests run as part of the full suite.

| Requirement | Baseline | Status | Tested behavior | Exact cases | SEC | ADR |
| --- | --- | --- | --- | --- | --- | --- |
| TEN-01 | 3/4 | Verified in SQLite lab | Central CRUD, retirement, persistence and rejected mutations | [persistent_registry](../tests/persistent_registry.rs) `typed_records_metadata_and_retirement_survive_reopen`, `registry_operations_reject_unscoped_tenant_and_foreign_central_callers` | 02, 05, 11 | [003](adr/0003-durable-central-registry.md) |
| TEN-02 | 3/4 | Verified in SQLite lab | App-owned tenant and domain models with exact owner and namespace checks | [typed_identity](../tests/typed_identity.rs) `typed_route_resolves_native_model_without_admitting_text_aliases`, `custom_domain_record_requires_exact_owner_namespace_and_current_revision` | 02, 05 | [001](adr/0001-tenant-identity-and-model-contracts.md) |
| TEN-03 | 3/4 | Verified in SQLite lab | Native key column, typed identities and rejected aliases | [typed_identity](../tests/typed_identity.rs) `canonical_keys_distinguish_kind_namespace_and_custom_tag`, `strict_route_parsing_round_trips_supported_keys_and_rejects_aliases`, `typed_route_resolves_native_model_without_admitting_text_aliases` | 02, 05 | [001](adr/0001-tenant-identity-and-model-contracts.md) |
| TEN-04 | 4 | Verified in SQLite lab | Six generators, explicit IDs and bounded collisions | [persistent_registry](../tests/persistent_registry.rs) `native_generator_forms_are_valid_and_persist_with_namespace`, `generated_keys_preserve_supplied_keys_and_bound_collision_retries`, `generated_duplicate_race_has_one_winner_and_no_overwrite` | 05 | [001](adr/0001-tenant-identity-and-model-contracts.md) |
| TEN-05 | 3/4 | Verified in SQLite lab | Typed school profile and JSON through update and reopen; reject malformed and reserved fields | [persistent_registry](../tests/persistent_registry.rs) `typed_records_metadata_and_retirement_survive_reopen`, `invalid_metadata_and_corrupted_rows_fail_closed_without_modifying_neighbors` | 05, 11 | [003](adr/0003-durable-central-registry.md) |
| TEN-07 | 3/4 | Verified in SQLite lab | Normalized primary and aliases, atomic transfer and duplicate claim race | [domains](../tests/domains.rs) `normalized_names_transfer_atomically_and_fence_both_owners`, `primary_and_alias_claims_have_one_winner` | 05, 12 | [003](adr/0003-durable-central-registry.md) |
| TEN-08 | 4 | Verified in SQLite lab | Shared lookup and ownership rules for primary and aliases | [domains](../tests/domains.rs) `normalized_names_transfer_atomically_and_fence_both_owners`, `primary_and_alias_claims_have_one_winner` | 05, 12 | [003](adr/0003-durable-central-registry.md) |
| CTX-02 | 3/4 | Verified in SQLite lab | Explicit manual authority and named resource selection | [database_isolation](../tests/database_isolation.rs) `selection_and_retained_reads_require_connection_ownership`, `stale_catalog_and_retained_connection_deny_new_incarnation_and_foreign_issuer` | 01, 02, 05 | [002](adr/0002-authorized-tenant-execution.md) |
| CTX-03 | 3/4 | Verified in SQLite lab | Observe by ID or exact record; stale parent stays invalid | [typed_identity](../tests/typed_identity.rs) `custom_domain_record_requires_exact_owner_namespace_and_current_revision` | 02, 05 | [004](adr/0004-durable-admission-and-drain.md) |
| CTX-04 | 3/4 | Verified in SQLite lab | Nested return, error, timeout, cancellation and panic restoration | [foundation](../tests/foundation.rs) `nesting_restores_the_enclosing_scope_after_success_and_error`, `cancellation_masks_tenancy_during_drop_and_restores_the_parent`, `reentry_timeout_and_panic_restore_the_exact_enclosing_authority` | 02, 03 | [002](adr/0002-authorized-tenant-execution.md) |
| CTX-09 | 3/4 | Verified in SQLite lab | Ordered observer batches and no committed notification on failure | [lifecycle](../tests/lifecycle.rs) `registry_events_pair_only_on_committed_transactions` | 05 | [003](adr/0003-durable-central-registry.md) |
| CTX-13 | E | Verified in SQLite lab | Sibling scope and keyed Laravel diagnostics; raw tasks start unscoped | [foundation](../tests/foundation.rs) `laravel_sibling_memos_and_trace_tags_are_bound_to_their_own_identity`, `spawned_tasks_start_unscoped_and_can_enter_an_explicit_scope` | 01, 03, 04 | [002](adr/0002-authorized-tenant-execution.md) |
| OPS-15 | 3/4 | Verified in SQLite lab | Independent synthetic fixtures and cleanup during unwind | [safety](../tests/safety.rs) `parallel_resets_and_unwind_remove_only_their_own_resources` | 03 | [003](adr/0003-durable-central-registry.md) |
| OPS-16 | E | Verified in SQLite lab | Reject unsafe catalog setup, audit denials and quarantine interrupted work | [safety](../tests/safety.rs) `rejected_admin_and_boot_paths_retain_only_opaque_evidence`, `rejected_local_mutations_record_redacted_actor_and_target` | 02, 03, 05, 11 | [005](adr/0005-offline-reconciliation.md) |

## Security boundaries and controls

TEN-03 also runs [`identity::tests::canonical_keys_round_trip_without_namespace_or_kind_collisions`](../src/identity.rs), a deterministic property matrix covering 2,304 encodings, all their truncated prefixes, three namespaces (including absent) and three key kinds. CTX-03 exercises same-tenant reentry and stale parents in [`reentry_timeout_and_panic_restore_the_exact_enclosing_authority`](../tests/foundation.rs) and [`fresh_same_tenant_scope_cannot_resume_a_child_of_a_closed_scope`](../tests/authority.rs). OPS-16 exercises [`cancelled_and_uncertain_operations_leave_persistent_quarantine`](../tests/durable_admission.rs) and [`reconcile_only_after_process_exit_rotation_and_review`](../tests/recovery.rs).

- **SEC-01.** Three distinct 1,000-operation checks exercise [authority](../tests/authority.rs), [local SQLite effects](../tests/database_isolation.rs) and [durable reads and writes](../tests/durable_admission.rs). A and B use equal local IDs. Both write tests inspect each physical file independently for every expected marker. The durable test also verifies that both tenants drain through another registry handle. These are isolation checks, not throughput measurements.
- **SEC-02/03/04.** [HTTP policy](../tests/http_tenancy.rs), [scope failures](../tests/foundation.rs) and [resource ownership](../tests/database_isolation.rs) cover denial before protected work, restoration and stale handles. [Native hook control](../tests/native_database_hooks.rs) demonstrates that a raw transaction can commit despite the wrong scope. Keep raw handles private. No stream, worker or WebSocket propagation is advertised.
- **SEC-05/12.** [Independent authorities](../tests/durable_admission.rs) reject stale grants and operation handles without invalidation messages. [Domain transfer](../tests/domains.rs) invalidates a previously authorized grant. [Process termination](../tests/recovery.rs) checks that live work blocks maintenance, the pending write rolls back, the reviewed older leases are archived once and fresh work can resume. This only covers the [local guard protocol](adr/0005-offline-reconciliation.md).
- **SEC-11.** [Administration tests](../tests/safety.rs) check denied actor, operation and opaque target tags for registry, catalog and local lifecycle failures, plus sensitive-marker absence and bounded retention. The application must authenticate operators, authorize each target and retain external incident evidence. The buffer is process-local.

## Reproduction and review

On Linux use the committed [manifest](../Cargo.toml) and [lockfile](../Cargo.lock) with Laravel Rust 0.6.0, database-sqlite only, Tokio 1.54.1, rusqlite 0.43.0 and libsqlite3-sys 0.40.0. Lockfile SHA-256 is `3c4aafbf7873a0c1534d620bfa8d372a52d4374c0d6629565b59a4f5a7fe29ec`.

```sh
cargo +1.99.0 test --locked
cargo +1.100.1 test --locked
cargo +1.100.1 fmt --all -- --check
cargo +1.100.1 clippy --locked --all-targets -- -D warnings
```

The Phase 1 follow-up implementation at `69ff1770cf2478453dc8bc8c5ad6a96be2e7ee7f` passed those commands on Ubuntu 24.04 x86-64 in [Package CI run 52070992090](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52070992090).

| Job | Result |
| --- | --- |
| [Rust 1.99.0 locked tests](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52070992090/job/161005551192) | 75 passed, 0 failed, including 4 compile-fail examples |
| [Rust 1.100.1 locked tests](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52070992090/job/161005551145) | 75 passed, 0 failed, including 4 compile-fail examples |
| [Rust 1.100.1 formatting and Clippy](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52070992090/job/161005550876) | Passed |

Both test jobs passed `concurrent_durable_reads_and_writes_preserve_physical_ownership`, `rejected_local_mutations_record_redacted_actor_and_target`, `typed_records_metadata_and_retirement_survive_reopen`, and `identity::tests::canonical_keys_round_trip_without_namespace_or_kind_collisions`.

The combined Phase 1 baseline on `main`, commit `9a21035b43387a297da13f8e5b30cf0245816ad3`, passed 73 tests on each pinned Rust version, formatting and Clippy in [Package CI run 52069793332](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52069793332). This is the reproducible locked package fixture required by P0-E00. Earlier passing runs cover [framework compatibility](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52024792111), [events](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52024802080), [reconciliation](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52024811338) and [audit and test isolation](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52024916386).

Registry open checks metadata and the guard file. Damage to other current-version tables can surface on first use. This lab does not guarantee full schema integrity checks at startup.

## Post-merge verification

The locked commands above passed on `main` at `01b771eef3f3f8b3b19f7652aec240230a625e81` following [PR #24](https://github.com/educonectgh/rust-tenancy-lab/pull/24). [Package CI run 52071845178](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52071845178)

| Job | Result |
| --- | --- |
| [Rust 1.99.0 locked tests](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52071845178/job/161008259240) | 75 passed, 0 failed |
| [Rust 1.100.1 locked tests](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52071845178/job/161008259246) | 75 passed, 0 failed |
| [Rust 1.100.1 formatting and Clippy](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52071845178/job/161008258929) | Passed |
