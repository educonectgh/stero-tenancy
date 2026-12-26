# Rust Tenancy

An independently designed, Rust-native multi-tenancy package for Laravel Rust. The project targets functional parity with the public behavior of Stancl Tenancy v3 and v4 while using idiomatic Rust, asynchronous execution and native Laravel Rust integration.

**Current status:** early typed identity, application-owned model contracts, experimental durable central SQLite registry, revision-checked admission/operation leases and guarded tenant SQLite reads/writes; explicit authority grants and process-local incarnation checks, HTTP policy and private native database handles. This is a private laboratory, not full parity or production-ready isolation. See the project status and proposed ADRs for limitations.

## Goals

- Make tenant-aware applications natural to build with Laravel Rust.
- Provide secure, explicit tenant identity, initialization, termination, resolution and resource isolation.
- Progressively support the identified tenancy features and database strategies without imposing a PHP-style architecture.
- Keep the package maintainable and ready for eventual open-source contribution.

Laravel Rust 0.4.0 is the initial pinned baseline. The project owner retains control of major architectural decisions, package naming, licensing and publication.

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
