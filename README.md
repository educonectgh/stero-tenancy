# Rust Tenancy

An independently designed, Rust-native multi-tenancy package for Laravel Rust. The project targets functional parity with the public behavior of Stancl Tenancy v3 and v4 while using idiomatic Rust, asynchronous execution and native Laravel Rust integration.

**Phase 2 is ready for implementation review.** See the [18 requirements and executable evidence](docs/PHASE_2.md) for the driver-independent HTTP boundary, lifecycle, provider and central installation command. The [feature tracker](SPEC.md#coverage-check) distinguishes merged work from pending review.

**Phase 1 merged in [#17](https://github.com/educonectgh/rust-tenancy-lab/pull/17).** The foundation covers typed identity, explicit execution, domain ownership, lifecycle notifications, revision checks, guarded SQLite operations and offline reconciliation. See the [requirements and test evidence](docs/PHASE_1.md) and [operational limits](docs/adr/0005-offline-reconciliation.md). This remains a private, experimental package.

## Goals

- Make tenant-aware applications natural to build with Laravel Rust.
- Provide secure, explicit tenant identity, initialization, termination, resolution and resource isolation.
- Progressively support the identified tenancy features and database strategies without imposing a PHP-style architecture.
- Keep the package maintainable and ready for eventual open-source contribution.

The package pins Laravel Rust 0.6.0. The original research baseline used 0.4.0. The project owner retains control of major architectural decisions, package naming, licensing and publication.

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
