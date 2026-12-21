# Package source

The foundation exposes `TenantId`, the `TenantRegistry` adapter contract and explicit async execution scopes.

## Using the foundation

- Parse an opaque, case-sensitive `TenantId` from a string. Identifiers preserve their original form and reject empty strings, control characters and surrounding whitespace.
- Implement `TenantRegistry` against the application's central store and call `lookup_tenant` inside `run_central`. A successful lookup establishes existence. The application separately authorizes the operation before scope entry.
- Use `run_central` or `run_tenant` to bind a scope to a future. Central scope can enter a tenant scope. Tenant scope can re-enter the same tenant and rejects a switch to central or another tenant. Use `require_central` and `require_tenant` at code boundaries that require a particular scope.
- Each poll sees the scope of its own operation. A pending operation checks its enclosing scope again when polled. Cancellation drops the started operation inside its scope, then restores the enclosing scope. Spawned tasks begin unscoped and can enter an explicit scope after application authorization.

Executor scoping uses Tokio. The HTTP adapter uses Laravel Rust 0.4.0's public middleware and routing APIs.

## Laravel Rust routes

Implement `http::TenantAuthorizer` with the application's central authentication and tenant access policy. It runs in central scope and receives the request and the candidate identifier from the matched route. The candidate comes from exactly one `{tenant}` route parameter. `ResolveTenant` checks the policy before querying the registry and enters tenant scope for downstream middleware, handler dependencies and the handler after both checks succeed.

```rust
routing.routes(move |routes| {
    routes
        .prefix("/schools/{tenant}")
        .middleware(ResolveTenant::new(registry, authorizer))
        .group(|routes| {
            routes.get("/records", records);
        });
});
```

Attach the resolver before middleware that needs tenant scope. Laravel Rust runs global middleware and the built-in `web` and `api` stacks before route-specific middleware. Register tenant stacks with `routing.routes` when middleware such as tenant-local sessions must run after the resolver. Public routes can be registered outside the tenant group.

Missing or invalid identifiers, unknown tenants and denied requests receive a `404`. A registry outage receives a `503`. The resolver marks tenant route responses `Cache-Control: no-store` because their contents depend on the caller. Policy errors use Laravel's error handling. The scope lasts through creation of the response. Tenancy for streamed response bodies and detached work requires a separate execution boundary.

## Tenant database access

Build one `database::TenantDatabases` catalog from trusted configuration with a tenant ID, connection name and existing SQLite file for each tenant. The catalog rejects two entries that refer to the same physical file, including through hard links. Keep file paths stable for the lifetime of the catalog and keep the files out of the application's ordinary Laravel database configuration. Share the catalog with route handlers that run after `ResolveTenant`.

`current()` selects the active tenant's connection. `connection(name)` checks the explicit name against the active tenant. Both return a `TenantConnection` that rechecks its owner at execution, including when retained between requests. Use `find::<Record>("records", id)` with a Laravel `db::FromRow` type to read by integer ID. `transaction` runs a callback with the same checked read handle in a native transaction. Nested calls use native savepoints.

Use `TenantDatabases::sqlite` for read-only access and `TenantDatabases::sqlite_writable` to allow writes. With a writable catalog, `update_text(table, id, column, value)` sets one text column by integer ID and returns the affected row count. Pass trusted table and column names and use a unique `id` column. The update runs in a guarded transaction and uses a savepoint when called inside a transaction callback. That outer callback controls when the update commits.

The catalog uses a private Laravel database manager. Raw SQL, native handles, streaming cursors, and manual transaction control are outside this API.

## Responsibilities

| Responsibility | Intended behavior |
|---|---|
| Tenant identity and contracts | Represent a stable tenant identifier and expose only the tenant information necessary to execute safely. Keep identity distinct from authority. |
| Registry and tenant management | Find and manage tenant records through a central registry; leave persistence and application-specific tenant attributes extensible. |
| Execution context | Distinguish explicit central execution from tenant execution. Bind immutable tenant state to the appropriate asynchronous operation, not a mutable global current tenant. Missing or conflicting scope must fail securely. |
| Lifecycle | Initialize and terminate a tenant scope deterministically; restore prior context after success, error or cancellation. Define how lifecycle notifications and resource setup are coordinated. |
| Identification | Resolve a tenant from supported request or explicit inputs; reject ambiguous or invalid identity and keep authorization distinct from lookup. |
| Framework integration and bootstrapping | Integrate via documented Laravel Rust extension points, with composable resource setup and cleanup where required. |

Persistence, additional identification strategies, lifecycle extensions and framework bootstrapping remain planned responsibilities.

## Later functionality

Additional database strategies and writes, migrations and provisioning; cache/Redis, sessions, storage, queues and background tasks; route and domain handling; maintenance, synchronization and remaining parity features. Use the [research report](../docs/research/Rust_Tenancy_Technical_Research_Report.md) to check scope.

## Boundaries

- The core tenancy concepts must not depend on one database or request identification strategy.
- Laravel Rust is the first integration target; no extra web-framework adapters are needed now.
- Do not implement a second ORM or copy PHP APIs mechanically.
- Do not substitute default connection selection for authorization or tenant isolation.
- Prefer small, explicit public APIs. Internal module boundaries should follow the evolving design, not speculative abstractions.

Add public API documentation and tests as resource behavior is introduced.
