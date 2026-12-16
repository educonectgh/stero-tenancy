# Package source

This directory will contain the implementation of the tenancy library. It is intentionally documentation-only at present.

## First design focus

| Responsibility | Intended behavior |
|---|---|
| Tenant identity and contracts | Represent a stable tenant identifier and expose only the tenant information necessary to execute safely. Keep identity distinct from authority. |
| Registry and tenant management | Find and manage tenant records through a central registry; leave persistence and application-specific tenant attributes extensible. |
| Execution context | Distinguish explicit central execution from tenant execution. Bind immutable tenant state to the appropriate asynchronous operation, not a mutable global current tenant. Missing or conflicting scope must fail securely. |
| Lifecycle | Initialize and terminate a tenant scope deterministically; restore prior context after success, error or cancellation. Define how lifecycle notifications and resource setup are coordinated. |
| Identification | Resolve a tenant from supported request or explicit inputs; reject ambiguous or invalid identity and keep authorization distinct from lookup. |
| Framework integration and bootstrapping | Integrate via documented Laravel Rust extension points, with composable resource setup and cleanup where required. |

These are responsibilities, not final Rust types or committed module names. We will add files or submodules incrementally as real implementations demand them.

## Later functionality

Database strategies, migrations and provisioning; cache/Redis, sessions, storage, queues and background tasks; route and domain handling; maintenance, synchronization and remaining parity features. Use the [research report](../docs/research/Rust_Tenancy_Technical_Research_Report.md) to check scope.

## Boundaries

- The core tenancy concepts must not depend on one database or request identification strategy.
- Laravel Rust is the first integration target; no extra web-framework adapters are needed now.
- Do not implement a second ORM or copy PHP APIs mechanically.
- Do not substitute default connection selection for authorization or tenant isolation.
- Prefer small, explicit public APIs. Internal module boundaries should follow the evolving design, not speculative abstractions.

When implementation starts, add Rust files, public API documentation and tests together. The first feature must demonstrate safe central/tenant execution before extending resource behavior.
