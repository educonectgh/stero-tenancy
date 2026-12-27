# Phase 2 identification and integration evidence

27 December 2026 · Laravel Rust 0.6.0 · awaiting owner review

This is the review index for the 18 Phase 2 requirements in [SPEC.md](../SPEC.md). The owner authorized work alongside [Phase 1 review](PHASE_1.md). The Phase 1 evidence merged in [#17](https://github.com/educonectgh/rust-tenancy-lab/pull/17). The provider decision and formal phase sign-off remain with the owner.

| ID | Behavior exercised | Executable evidence |
| --- | --- | --- |
| TEN-06 | Encrypted attributes and credential references, wrong tenant or purpose, wrong key, rotation window, retired key, malformed envelope, redacted errors and protected serialization | [Vault tests](../tests/secrets.rs), [compile-fail job payload](../src/secrets.rs), [native storage](../tests/provider.rs) |
| ID-01 | Canonical host, wrong membership, malformed and unknown hosts, URI disagreement and forwarded host | [Host boundaries](../tests/identification.rs), [raw edge](../src/identification/mod.rs) |
| ID-02 | Only one label under an exact configured suffix. Reject nested, similar, bare and central hosts | [Host boundaries](../tests/identification.rs) |
| ID-03 | Full domain and subdomain agree, resolve singly or fail on ambiguity | [Host boundaries](../tests/identification.rs) |
| ID-04 | Retained binding and stripped route with preserved query. Reject missing IDs, encoded separators, traversal and central route collisions | [Path and configuration](../tests/identification.rs) |
| ID-05 | Custom required query and header, duplicate raw fields, malformed and contradictory hints even with a valid host | [Required hints](../tests/identification.rs) |
| ID-07 | Listed HTTPS Origin plus independent policy. Deny missing, spoofed and wrong-member cases | [Origin checks](../tests/identification.rs) |
| ID-08 | ID and slug lookups, exact relationship projection, unsafe columns, unexpected data and nonunique rows | [Path and projection](../tests/identification.rs) |
| ID-10 | Custom account directory, explicit failure status, timeout, ambiguity and reassignment before permit | [External resolution](../tests/identification.rs) |
| ID-11 | Disjoint central, tenant and shared entry hosts. No tenant observation on a central response | [Host checks](../tests/identification.rs) |
| ID-12 | Explicit universal route, allowed central and tenant branches. Unknown host or invalid supplied hint cannot fall back | [Universal routes](../tests/identification.rs) |
| ID-13 | Policy runs before route matching. Route parameter binding, service injection, request authorization and validation observe tenant scope. Failed startup reaches none of them | [Real provider and Laravel Valid extractor](../tests/automatic.rs) |
| CTX-01 | Provider establishes scope automatically. Paired A/B requests, failed and cancelled initialization, raw spawned tasks and permit release | [Automatic execution](../tests/automatic.rs) |
| CTX-06 | Ordered dependencies, per-tenant selection, rejected invalid ordering and missing prerequisites | [Bootstrap selection](../tests/bootstrap.rs) |
| CTX-07 | Compensate partial startup in reverse order, quarantine failed cleanup, release after cancellation and unwind | [Bootstrap failures](../tests/bootstrap.rs), [permit order](../tests/automatic.rs) |
| CTX-08 | Enabled once per application, disabled stays inactive, duplicate declaration prevents boot before effects | [Provider boot](../tests/provider.rs) |
| CTX-10 | Initialization, start, ready, failure, end and reversion sequence, observer failure, tenant attribution and cancellation | [Lifecycle trace](../tests/bootstrap.rs), [request trace](../tests/automatic.rs) |
| OPS-09 | Explicit command, no boot migration, repeat install, populated upgrade, wrong issuer and tenant denial, unchanged tenant schema and rejection of unknown layout | [Provider and native migration fixture](../tests/provider.rs), [install instructions](../src/README.md#install-on-laravel-rust-060) |

## Security and integration decision for review

- **SEC-02 and SEC-09.** Use a dedicated application and declare all paths. Prepend the provider before routing. Keep membership independent from resolution. Recheck after policy and require the application directory to issue an atomic permit that fences ownership through cleanup. The tests use synthetic identities and immutable or simulated directories. A real adapter must provide its own concurrency and durability evidence. See [ingress constraints](../src/README.md#early-http-identification).
- **SEC-03.** The [scope tests](../tests/foundation.rs) exercise nested restoration, including timeout and unwind. The automatic test coordinates 500 pairs of overlapping requests on one application with a barrier and checks both bodies, missing ambient scope, detached task denial and exact release counts. This measures correctness only. Bootstrap cleanup is synchronous and must remain safe during Drop. A failed cleanup quarantines the affected pipeline step locally. No detached tasks, deferred streaming access or async cleanup guarantees.
- **Ordering.** The [0.6.0 provider API](https://github.com/laravel/rust-framework/blob/90557bbd313caab511cdeb703aea88b7e91d4214/src/foundation/provider.rs) enables registration and one-time boot. Laravel's [proxy filter](https://github.com/laravel/rust-framework/blob/90557bbd313caab511cdeb703aea88b7e91d4214/crates/http/src/http/middleware/proxies.rs) removes untrusted forwarding fields before middleware. Use strict_router for raw edge rejection. The original client URI survives a route rewrite. Keep the tested middleware ordering and recheck it after changing providers.
- **Deferred acceptance.** TEN-10 has synchronous lifecycle evidence only. ID-15 has routing and failure configuration evidence only. Session ordering, cookie identity, impersonation, queues, cloned routes and future resource adapters need their own tests in the assigned phases. Review the provider, durable admission assumptions and security gates before any Phase 3 strategy.
- **Storage.** The driver-free contract has no database dependency on a specific engine. The optional Laravel schema builder ran on SQLite. PostgreSQL, MySQL and MariaDB runtime behavior, DDL failure recovery, permissions and cross-tenant isolation remain unverified. No shared-row or production migration claim.

The served-router case `served_router_rejects_raw_forwarding_and_scopes_global_middleware` uses the real provider, `strict_router` and an appended global middleware. It checks raw header rejection before lookup or policy, tenant scope through route execution, and failed startup before downstream work.

The case `shared_directory_fences_reassignment_at_admission_and_through_cleanup` uses two Laravel application instances with independent authorities over a shared in-process directory. A read lock pins observed ownership from atomic admission through lifecycle cleanup. Reassignment after the gateway's last lookup denies the stale admission, an active permit prevents reassignment, and the writer can acquire the lock after cleanup. This evidence applies to the single-process lab directory. See [automatic tests](../tests/automatic.rs).

## Reproduce and review

Local Rust 1.100.1 passed 45 tests with no default features and 91 with SQLite, including compile-fail examples. Formatting, Clippy and documentation passed. The initial SQLite run reported a lock error in the Phase 1 durable read stress test. The isolated test and full suite then passed unchanged. Treat SQLite lock contention as an availability risk. No failure retry or lease bypass was added. The [combined CI run](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52070611672) covers [90f1214](https://github.com/educonectgh/rust-tenancy-lab/commit/90f121495a92f1f78d87a6376844b59623c5b5d9).

Use the committed [lockfile](../Cargo.lock) and Rust 1.100.1 on Linux. Package CI runs the default SQLite configuration on both pinned Rust versions, plus driver-free core and native-schema without a driver on Rust 1.100.1. Default SQLite includes native-schema and exercises its actual DDL. Check the exact head and results on the linked PRs before accepting.

```sh
cargo fmt --check
cargo tree --locked --no-default-features -e normal
cargo test --locked --no-default-features
cargo clippy --locked --no-default-features --all-targets -- -D warnings
cargo test --locked --no-default-features --features native-schema
cargo clippy --locked --no-default-features --features native-schema --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-default-features --no-deps
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
```

Review in dependency order after [#17](https://github.com/educonectgh/rust-tenancy-lab/pull/17) · [#18 core and encryption](https://github.com/educonectgh/rust-tenancy-lab/pull/18) · [#19 lifecycle](https://github.com/educonectgh/rust-tenancy-lab/pull/19) · [#20 identification](https://github.com/educonectgh/rust-tenancy-lab/pull/20) · [#21 provider and installation](https://github.com/educonectgh/rust-tenancy-lab/pull/21) · [#22 integrated evidence](https://github.com/educonectgh/rust-tenancy-lab/pull/22).
