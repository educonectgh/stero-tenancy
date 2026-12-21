# Package tests

`cargo test --locked` runs `foundation.rs` and `http_tenancy.rs`. The HTTP suite sends requests through a Laravel Rust 0.4.0 application and uses synthetic policy and registry adapters. It checks execution order through handler dependency resolution, plus the responses to unknown, unauthorized and malformed requests and registry outages.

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
