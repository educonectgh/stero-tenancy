# Rust Tenancy

Private Rust-native tenancy for Laravel Rust 0.7.0.

Run `npm ci` after cloning to install Husky. Quick checks staged content before commits. Standard checks affected functionality before pushes. Full is manual for releases, milestones and readiness reviews. See [local verification](tests/README.md).

## Install in a Laravel for Rust application

Run from this checkout with a fresh application.

```sh
host=/absolute/path/to/app
cargo add --manifest-path "$host/Cargo.toml" --path "$PWD"
cargo run --locked --manifest-path installer/Cargo.toml -- tenancy:install "$host"
cd "$host"
cargo run -- list
```

The [interactive installer](installer/README.md) detects the central engine
and defaults to a dedicated database per tenant and UUID v7 IDs.
PostgreSQL also supports a separate schema per tenant. Review the proposed
configuration, models, provider, migrations and optional offline AI skills
before confirming. Use `--quick --dry-run` for a read-only preview.

Laravel's configured default remains central. For a named connection set `tenancy.database.central_connection = Some("central".into());`.

1. Check the [driver and strategy](docs/TENANCY_CONFIG.md). With all six central
   migrations registered and a reviewed connection named `central`, run
   `cargo run --locked -- migrate --database central`.
2. Have an authorized operator [initialize the empty store](installer/README.md#secure-initialization)
   once. Publishing, migrating and booting grant no access.
3. [Create and manage tenants](docs/TENANCY_CONFIG.md#create-and-manage-tenants)
   inside authorized central operations. Configure [identification and workers](docs/TENANCY_CONFIG.md#http-and-queues)
   and [tenant commands](docs/TENANT_COMMANDS.md) for approved workloads.

Fresh installations on one trusted Linux host use native durable authority.
Run `cargo run --locked -- tenancy:install` after migration. Boot never enrolls a store.
Registry writes do not enroll tenants for HTTP, queue or database access.
The existing application integration remains available. See the
[release gates](docs/DURABLE_AUTHORITY_READINESS.md) and [project status](docs/PROJECT_STATUS.md).

## Goals

- Make tenant-aware applications natural to build with Laravel Rust.
- Provide secure, explicit tenant identity, initialization, termination, resolution and resource isolation.
- Progressively support the identified tenancy features and database strategies without imposing a PHP-style architecture.
- Keep the package maintainable and ready for eventual open-source contribution.

The package targets the exact Laravel Rust 0.7.0 release. The signed-off Phase 1 and 2 evidence was obtained on 0.6.0; see the [upgrade verification](docs/UPGRADE_070.md) before claiming equivalent evidence. The original research baseline used 0.4.0. The project owner retains control of major architectural decisions, package naming, licensing and publication.

## Repository layout

| Directory | Purpose |
|---|---|
| [src/](src/README.md) | Tenant identity, central registry contract and async execution scopes. |
| [tests/](tests/README.md) | Tests of our package's public behavior, integration and security boundaries. |
| [examples/](examples/README.md) | Small, runnable examples of package usage, added once APIs exist. |
| [docs/](docs/README.md) | Technical documentation, project status, roadmap and design decisions. |
| [docs/research/](docs/research/README.md) | Preserved primary-source research and parity inventory. |
| [docs/adr/](docs/adr/README.md) | Records of meaningful architectural decisions. |
| [experiments/](experiments/README.md) | Optional, narrowly scoped investigations and historical results. |

Run the synthetic foundation, HTTP and SQLite integration tests and compile-fail examples with `cargo test --locked`. Package CI checks the committed lockfile and formatting/lints. See [source usage](src/README.md) for the grant- and verifier-bound API (a bare tenant ID is not a grant).

## Development approach

Build a small, useful foundation first, then evolve it feature by feature. Research and tests accompany the actual feature rather than requiring a separate experiment for every framework capability. Add a spike only when a material unknown or security risk requires it. Prefer public Laravel Rust APIs, explicit boundaries and reviewable changes.

The repository remains private. Never commit real tenant records, credentials, secrets or production application data.

## Start here

- [Current project status and roadmap](docs/PROJECT_STATUS.md)
- [Source layout and foundational responsibilities](src/README.md)
- [Technical research report](docs/research/Rust_Tenancy_Technical_Research_Report.md)
- [Engineering collaboration rules](AGENTS.md)
