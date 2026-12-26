# Package tests

`cargo test --locked` runs the foundation, authority, HTTP, and database integration suites plus compile-fail examples. The HTTP suites send requests through a Laravel Rust 0.4.0 application and use synthetic policy and registry adapters. Run `cargo test --locked --test database_isolation --test native_database_hooks` for the tenant SQLite boundary and the pinned framework's native transaction hook gap.

## What we test

- Tenant identifier validation, registry behavior and resolution errors.
- Initialization, termination, nesting and correct restoration after errors or cancellation.
- Concurrent tenant operations with strict identity isolation.
- Authorization: explicit central capability, missing scope, cross-tenant access and stale handles must fail safely.
- Actual Laravel Rust integration; database, cache, storage, session and queue isolation as each feature is introduced.
- Supported database strategies using real engine fixtures when engine behavior is the point of the test.

Prefer assertions that demonstrate a real requirement and negative cases that expose incorrect guards. Test our package, not every independent feature of the upstream framework.

## Fixtures and reproducibility

Use synthetic tenants A and B with overlapping local record IDs and distinct markers. Never use private customer or production data. Synchronize concurrency tests explicitly rather than relying on timing sleeps. Keep default tests practical and clearly label tests requiring external services.

Record exact commands, versions and CI outcomes. A successful compile or one passing case is not a claim of complete parity or security.

The authority tests use process-local synthetic issuers and generation snapshots; the multithreaded 1,000-operation test is a scope/admission fixture, not a real database load test. CI tests the exact locked package and records results.
