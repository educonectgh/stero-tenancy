# Phase 2 identification and integration evidence

27 December 2026 · Laravel Rust 0.6.0 · single-host Linux lab

## Owner sign-off

On 27 December 2026 the project owner approved Phase 2 for the tested Linux lab configurations at `a8091afae4d47f788792bb95b07d2fcfe9e5e756`. The scope covers the driver-free core and the native schema adapter with SQLite. [Phase 1 sign-off](PHASE_1.md#owner-sign-off)

Serve `strict_router` on the dedicated listener and append tenant-sensitive middleware after ingress. The directory evidence uses two application instances over shared in-process state. A deployment directory needs its own proof of atomic admission and permit lifetime. SQLite is the verified native DDL driver. Session ordering, queued lifecycle, other database engines, and production deployment remain outside this sign-off.

## Requirement verification

All 18 rows are mandatory Phase 2 requirements. The [specification](../SPEC.md) records each row's version and priority. The linked cases ran in the [post-merge CI matrix](#post-merge-verification). Native DDL cases apply to SQLite. Use `cargo test --locked <case>` with the relevant feature flags below to repeat an individual case.

| ID | Status | Behavior exercised | Executable evidence and test cases | SEC |
| --- | --- | --- | --- | --- |
| TEN-06 | Verified in lab | Encrypted attributes and credential references, wrong tenant or purpose, wrong key, rotation window, retired key, malformed envelope, redacted errors and protected serialization | [Vault tests](../tests/secrets.rs), [compile-fail job payload](../src/secrets.rs), [native storage](../tests/provider.rs). `envelopes_are_bound_to_tenant_purpose_and_key_window`, `real_central_ddl_preserves_envelopes_and_never_touches_tenant` | 02, 11 |
| ID-01 | Verified in lab | Canonical host, wrong membership, malformed and unknown hosts, URI disagreement and forwarded host | [Host boundaries](../tests/identification.rs), [raw edge](../src/identification/mod.rs). `host_boundaries_and_agreement`, `served_router_rejects_raw_forwarding_and_scopes_global_middleware` | 02, 09 |
| ID-02 | Verified in lab | Only one label under an exact configured suffix. Reject nested, similar, bare and central hosts | [Host boundaries](../tests/identification.rs). `host_boundaries_and_agreement` | 02, 09 |
| ID-03 | Verified in lab | Full domain and subdomain agree, resolve singly or fail on ambiguity | [Host boundaries](../tests/identification.rs). `host_boundaries_and_agreement` | 02, 09 |
| ID-04 | Verified in lab | Retained binding and stripped route with preserved query. Reject missing IDs, encoded separators, traversal and central route collisions | [Path and configuration](../tests/identification.rs). `path_projection_and_binding`, `reject_untrusted_configuration_and_route_escape` | 02, 09 |
| ID-05 | Verified in lab | Custom required query and header, duplicate raw fields, malformed and contradictory hints even with a valid host | [Required hints](../tests/identification.rs). `required_hints_cannot_override_each_other` | 02, 09 |
| ID-07 | Verified in lab | Listed HTTPS Origin plus independent policy. Deny missing, spoofed and wrong-member cases | [Origin checks](../tests/identification.rs). `origin_and_external_resolvers_have_no_authority` | 02, 09 |
| ID-08 | Verified in lab | ID and slug lookups, exact relationship projection, unsafe columns, unexpected data and nonunique rows | [Path and projection](../tests/identification.rs). `path_projection_and_binding` | 02, 09 |
| ID-10 | Verified in lab | Custom account directory, explicit failure status, timeout, ambiguity and reassignment before permit | [External resolution](../tests/identification.rs). `origin_and_external_resolvers_have_no_authority`, `shared_directory_fences_reassignment_at_admission_and_through_cleanup` | 02, 05, 09 |
| ID-11 | Verified in lab | Disjoint central, tenant and shared entry hosts. No tenant observation on a central response | [Host checks](../tests/identification.rs). `host_boundaries_and_agreement` | 02, 09 |
| ID-12 | Verified in lab | Explicit universal route, allowed central and tenant branches. Unknown host or invalid supplied hint cannot fall back | [Universal routes](../tests/identification.rs). `universal_requires_explicit_policy_and_no_invalid_hint` | 02, 09 |
| ID-13 | Verified in lab | Policy runs before route matching. Route parameter binding, service injection, request authorization and validation observe tenant scope. Failed startup reaches none of them | [Real provider and Laravel Valid extractor](../tests/automatic.rs). `admission_precedes_route_binding_service_authorization_and_validation`, `served_router_rejects_raw_forwarding_and_scopes_global_middleware` | 02, 03, 09 |
| CTX-01 | Verified in lab | Provider establishes scope automatically. Paired A/B requests, failed and cancelled initialization, raw spawned tasks and permit release | [Automatic execution](../tests/automatic.rs). `one_thousand_overlapping_requests_use_their_own_scope`, `cancellation_during_initialization_reverts_before_permit_release` | 01, 02, 03 |
| CTX-06 | Verified in lab | Ordered dependencies, per-tenant selection, rejected invalid ordering and missing prerequisites | [Bootstrap selection](../tests/bootstrap.rs). `per_tenant_selection_dependency_validation_and_order` | 03 |
| CTX-07 | Verified in lab | Compensate partial startup in reverse order, quarantine failed cleanup, release after cancellation and unwind | [Bootstrap failures](../tests/bootstrap.rs), [permit order](../tests/automatic.rs). `partial_start_cleanup_failure_observer_error_and_cancel_are_contained`, `shared_directory_fences_reassignment_at_admission_and_through_cleanup` | 03 |
| CTX-08 | Verified in lab | Enabled once per application, disabled stays inactive, duplicate declaration prevents boot before effects | [Provider boot](../tests/provider.rs). `feature_boot_is_once_per_app_and_validates_before_effects` | 02 |
| CTX-10 | Verified in lab | Initialization, start, ready, failure, end and reversion sequence, observer failure, tenant attribution and cancellation | [Lifecycle trace](../tests/bootstrap.rs), [request trace](../tests/automatic.rs). `handler_unwind_reverts_all_steps_in_reverse_order`, `cancellation_during_initialization_reverts_before_permit_release` | 03 |
| OPS-09 | Verified in lab | Explicit command, no boot migration, repeat install, populated upgrade, wrong issuer and tenant denial, unchanged tenant schema and rejection of unknown layout | [Provider and native migration fixture](../tests/provider.rs), [install instructions](../src/README.md#install-on-laravel-rust-060). `install_is_explicit_verified_and_idempotent`, `real_central_ddl_preserves_envelopes_and_never_touches_tenant` | 02, 11 |

## Security and integration limits

- **SEC-02 and SEC-09.** Use a dedicated application and declare all paths. Prepend the provider before routing. Keep membership independent from resolution. Recheck after policy and require the application directory to issue an atomic permit that fences ownership through cleanup. The tests use synthetic identities and immutable or simulated directories. A real adapter must provide its own concurrency and durability evidence. See [ingress constraints](../src/README.md#early-http-identification).
- **SEC-03.** The [scope tests](../tests/foundation.rs) exercise nested restoration, including timeout and unwind. The automatic test coordinates 500 pairs of overlapping requests on one application with a barrier and checks both bodies, missing ambient scope, detached task denial and exact release counts. This measures correctness only. Bootstrap cleanup is synchronous and must remain safe during Drop. A failed cleanup quarantines the affected pipeline step locally. No detached tasks, deferred streaming access or async cleanup guarantees.
- **Ordering.** The [0.6.0 provider API](https://github.com/laravel/rust-framework/blob/90557bbd313caab511cdeb703aea88b7e91d4214/src/foundation/provider.rs) enables registration and one-time boot. Laravel's [proxy filter](https://github.com/laravel/rust-framework/blob/90557bbd313caab511cdeb703aea88b7e91d4214/crates/http/src/http/middleware/proxies.rs) removes untrusted forwarding fields before middleware. Use strict_router for raw edge rejection. The original client URI survives a route rewrite. Keep the tested middleware ordering and recheck it after changing providers.
- **Deferred acceptance.** TEN-10 has synchronous lifecycle evidence only. ID-15 has routing and failure configuration evidence only. Session ordering, cookie identity, impersonation, queues, cloned routes and future resource adapters need their own tests in the assigned phases. Review the provider, durable admission assumptions and security gates before any Phase 3 strategy.
- **Storage.** The driver-free contract has no database dependency on a specific engine. The optional Laravel schema builder ran on SQLite. PostgreSQL, MySQL and MariaDB runtime behavior, DDL failure recovery, permissions and cross-tenant isolation remain unverified. No shared-row or production migration claim.

The served-router case `served_router_rejects_raw_forwarding_and_scopes_global_middleware` uses the real provider, `strict_router` and an appended global middleware. It checks raw header rejection before lookup or policy, tenant scope through route execution, and failed startup before downstream work.

The case `shared_directory_fences_reassignment_at_admission_and_through_cleanup` uses two Laravel application instances with independent authorities over a shared in-process directory. A read lock pins observed ownership from atomic admission through lifecycle cleanup. Reassignment after the gateway's last lookup denies the stale admission, an active permit prevents reassignment, and the writer can acquire the lock after cleanup. This evidence applies to the single-process lab directory. See [automatic tests](../tests/automatic.rs).

## Reproduce and review

The acceptance commands run on Ubuntu 24.04 x86-64 with Laravel Rust 0.6.0. Lockfile SHA-256 at the tested commit is `0aeb6bd8b527084484544ab7061d2dce34f3fb72a8020fce196def7b0088f980`.

### Post-merge verification

Package CI passed on `main` at `a8091afae4d47f788792bb95b07d2fcfe9e5e756` after PRs #18–#23. Both SQLite jobs passed the native DDL regression and all three test jobs passed the served-router and directory admission regressions. [Package CI run 52080219140](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52080219140)

| Job | Command | Result |
| --- | --- | --- |
| [SQLite and native schema, Rust 1.99.0](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52080219140/job/161035047218) | `cargo +1.99.0 test --locked --no-default-features --features sqlite,native-schema` | 95 passed, 0 failed |
| [SQLite and native schema, Rust 1.100.1](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52080219140/job/161035046850) | `cargo +1.100.1 test --locked --no-default-features --features sqlite,native-schema` | 95 passed, 0 failed |
| [Driver-free core, Rust 1.100.1](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52080219140/job/161035047087) | `cargo +1.100.1 test --locked --no-default-features` and `cargo +1.100.1 clippy --locked --no-default-features --all-targets -- -D warnings` | 47 passed, 0 failed. Clippy passed. |
| [Formatting and lint, Rust 1.100.1](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52080219140/job/161035047135) | `cargo +1.100.1 fmt --all -- --check` and `cargo +1.100.1 clippy --locked --all-targets -- -D warnings` | Both passed |

Local Rust 1.100.1 passed 45 tests with no default features and 91 with SQLite, including compile-fail examples. Formatting, Clippy and documentation passed. The initial SQLite run reported a lock error in the Phase 1 durable read stress test. The isolated test and full suite then passed unchanged. Treat SQLite lock contention as an availability risk. No failure retry or lease bypass was added. The [combined CI run](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52070611672) covers [90f1214](https://github.com/educonectgh/rust-tenancy-lab/commit/90f121495a92f1f78d87a6376844b59623c5b5d9).

Use the committed [lockfile](../Cargo.lock) and Rust 1.100.1 on Linux. Package CI runs SQLite and native-schema together on both pinned Rust versions and the driver-free core on Rust 1.100.1. Laravel Rust 0.6.0 requires a database driver when native-schema is enabled. SQLite is the lab's verified schema driver and is included in the default configuration. Check the exact head and results on the linked PRs before accepting.

```sh
cargo fmt --check
cargo tree --locked --no-default-features -e normal
cargo test --locked --no-default-features
cargo clippy --locked --no-default-features --all-targets -- -D warnings
cargo test --locked --no-default-features --features sqlite,native-schema
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-default-features --no-deps
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
```

Review in dependency order after [#17](https://github.com/educonectgh/rust-tenancy-lab/pull/17) · [#18 core and encryption](https://github.com/educonectgh/rust-tenancy-lab/pull/18) · [#19 lifecycle](https://github.com/educonectgh/rust-tenancy-lab/pull/19) · [#20 identification](https://github.com/educonectgh/rust-tenancy-lab/pull/20) · [#21 provider and installation](https://github.com/educonectgh/rust-tenancy-lab/pull/21) · [#22 integrated evidence](https://github.com/educonectgh/rust-tenancy-lab/pull/22).
