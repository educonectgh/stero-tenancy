# Package source

The foundation exposes `TenantId`, the `TenantRegistry` adapter contract and explicit async execution scopes.

## Using the foundation

- Parse an opaque, case-sensitive `TenantId` from a string. Identifiers preserve their original form and reject empty strings, control characters and surrounding whitespace.
- Implement `TenantRegistry` against the application's central store and call `lookup_tenant` inside `run_central`. A successful lookup establishes existence. The application separately authorizes the operation before scope entry.
- Use `run_central` or `run_tenant` to bind a scope to a future. Central scope can enter a tenant scope. Tenant scope can re-enter the same tenant and rejects a switch to central or another tenant. Use `require_central` and `require_tenant` at code boundaries that require a particular scope.
- Each poll sees the scope of its own operation. A pending operation checks its enclosing scope again when polled. Cancellation drops the started operation inside its scope, then restores the enclosing scope. Spawned tasks begin unscoped and can enter an explicit scope after application authorization.

Executor scoping uses Tokio, which is the only runtime dependency of the foundation. Storage adapters and Laravel Rust integration are separate stages.

## Responsibilities

| Responsibility | Intended behavior |
|---|---|
| Tenant identity and contracts | Represent a stable tenant identifier and expose only the tenant information necessary to execute safely. Keep identity distinct from authority. |
| Registry and tenant management | Find and manage tenant records through a central registry; leave persistence and application-specific tenant attributes extensible. |
| Execution context | Distinguish explicit central execution from tenant execution. Bind immutable tenant state to the appropriate asynchronous operation, not a mutable global current tenant. Missing or conflicting scope must fail securely. |
| Lifecycle | Initialize and terminate a tenant scope deterministically; restore prior context after success, error or cancellation. Define how lifecycle notifications and resource setup are coordinated. |
| Identification | Resolve a tenant from supported request or explicit inputs; reject ambiguous or invalid identity and keep authorization distinct from lookup. |
| Framework integration and bootstrapping | Integrate via documented Laravel Rust extension points, with composable resource setup and cleanup where required. |

Persistence, request identification, lifecycle extensions and framework bootstrapping remain planned responsibilities.

## Later functionality

Database strategies, migrations and provisioning; cache/Redis, sessions, storage, queues and background tasks; route and domain handling; maintenance, synchronization and remaining parity features. Use the [research report](../docs/research/Rust_Tenancy_Technical_Research_Report.md) to check scope.

## Boundaries

- The core tenancy concepts must not depend on one database or request identification strategy.
- Laravel Rust is the first integration target; no extra web-framework adapters are needed now.
- Do not implement a second ORM or copy PHP APIs mechanically.
- Do not substitute default connection selection for authorization or tenant isolation.
- Prefer small, explicit public APIs. Internal module boundaries should follow the evolving design, not speculative abstractions.

Add public API documentation and tests as resource behavior is introduced.
