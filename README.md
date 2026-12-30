# Rust Tenancy

This private package is moving to one built-in native authority. The
[release gates](docs/DURABLE_AUTHORITY_READINESS.md) still block native
application boot. Use the [current configuration guide](docs/TENANCY_CONFIG.md)
for lab applications. Keep experimental registries isolated from existing data.

**Phase 4 is signed off for the Linux lab.** See the [owner decision, CI evidence and integration boundaries](docs/PHASE_4.md#owner-sign-off).

An independently designed, Rust-native multi-tenancy package for Laravel Rust. The project targets functional parity with the public behavior of Stancl Tenancy v3 and v4 while using idiomatic Rust, asynchronous execution and native Laravel Rust integration.

**Phase 3b is signed off for the shared PostgreSQL 18.7 lab.** The approval covers DB-14 through DB-20. [Owner decision and verification](docs/PHASE_3B.md#owner-sign-off)

**Phase 3a is signed off for the structural database lab.** The approval covers SQLite, PostgreSQL 18.7, MySQL 9.7.4, and MariaDB 12.3.4. [Owner decision and verification](docs/PHASE_3A.md#owner-sign-off)

**Phase 2 is signed off for the driver-free and SQLite lab configurations on Linux.** The evidence covers the HTTP boundary, lifecycle, provider and central installation command. See the [owner decision and verification results](docs/PHASE_2.md#owner-sign-off) and [feature tracker](SPEC.md#coverage-check).

**Phase 1 is signed off for the single-host Linux/SQLite lab.** The foundation covers typed identity, explicit execution, domain ownership, lifecycle notifications, revision checks, guarded SQLite operations and offline reconciliation. This remains a private, experimental package. See the [owner decision and test evidence](docs/PHASE_1.md#owner-sign-off) and [operational limits](docs/adr/0005-offline-reconciliation.md).

## Install in a Laravel for Rust application

Once the host depends on this package, run the [standalone installer](installer/README.md)
from the package checkout. It registers the console provider and creates
`src/config/tenancy.rs` with no tenants or permissions enabled.

```sh
cargo run --locked --manifest-path installer/Cargo.toml -- tenancy:install /path/to/host
```

See the [tenant command quickstart](docs/TENANT_COMMANDS.md) for
`tenancy:list`, `tenancy:migrate`, `tenancy:seed`, `tenancy:fresh` and
`tenancy:run`. The installer creates no permissions or database tables.

The standalone command only scaffolds source. To install the protected
central tables, configure the [explicit central connection and operator](installer/README.md#enable-central-schema-installation)
in the host and run its own `cargo run --locked -- tenancy:install`.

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
