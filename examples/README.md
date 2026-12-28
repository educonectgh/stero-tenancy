# Usage examples

The [tenant and central admin integration](../tests/durable_admission/phase4.rs) is a runnable Laravel routing example with synthetic SQLite data. Run `cargo test --locked --test durable_admission feat_17_` from the repository root. The authorized tenant update and central action succeed. Cross-tenant routes and unauthorized actions are denied.

The [local deployment lab](DEPLOYMENT.md) runs PostgreSQL, SQLite and Redis with synthetic fixtures and checks fail-closed readiness.

Start with examples that correspond to working functionality:

1. Register a synthetic tenant and resolve it from an explicit identifier.
2. Enter central or tenant execution and demonstrate context restoration.
3. Integrate with a minimal Laravel Rust application.
4. Demonstrate isolated database-backed data for two tenants.
5. Show resource integration (cache, files, sessions and queues) when implemented.

Each example should explain prerequisites, configuration, what it demonstrates, the exact run command and the expected result. Use small synthetic fixtures and placeholder values instead of real applications or secrets. Keep examples aligned with the current supported API; avoid representing proposed or unverified features as working examples.
