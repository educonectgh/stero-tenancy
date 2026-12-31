# Contributing to Stero Tenancy

For security issues, follow the [private reporting instructions](SECURITY.md).
For other bugs, include the version, enabled features, database driver and
a small reproduction with synthetic tenants.

## Working from a checkout

1. Install Rust, Cargo, rustfmt, Clippy and Node.js. Run `npm ci` to install
   the repository's Git hooks.
2. Make one focused change and exercise it through the public API. For changes
   to access checks, test both the authorized operation and a denied operation
   for a different tenant. Use synthetic data throughout.
3. Run the smallest relevant check. For example, use
   `cargo test --locked --features installer --test install` for installer changes
   or `cargo doc --locked --all-features --no-deps` for the API reference.
4. Describe the behavior, risks and checks you ran. Flag any untested
   configurations and changes to public APIs or stored data.

Use Conventional Commits with `[skip ci]`. Husky adds the marker when missing,
checks staged changes before commit and runs targeted checks before push.
Keep hooks enabled. See the [verification guide](tests/README.md) for local
prerequisites, database fixtures and manual release checks.
