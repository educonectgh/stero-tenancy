# Rust Tenancy

An independently designed, Rust-native multi-tenancy package for Laravel Rust. The project targets functional parity with the public behavior of Stancl Tenancy v3 and v4 while using idiomatic Rust, asynchronous execution and native Laravel Rust integration.

**Current status:** documentation-only package skeleton. No package implementation, release or runtime tenancy guarantees yet.

## Goals

- Make tenant-aware applications natural to build with Laravel Rust.
- Provide secure, explicit tenant identity, initialization, termination, resolution and resource isolation.
- Progressively support the identified tenancy features and database strategies without imposing a PHP-style architecture.
- Keep the package maintainable and ready for eventual open-source contribution.

Laravel Rust 0.4.0 is the initial pinned baseline. The project owner retains control of major architectural decisions, package naming, licensing and publication.

## Repository layout

| Directory | Purpose |
|---|---|
| [src/](src/README.md) | Actual package source; first design will focus on tenant identity and execution context. |
| [tests/](tests/README.md) | Tests of our package's public behavior, integration and security boundaries. |
| [examples/](examples/README.md) | Small, runnable examples of package usage, added once APIs exist. |
| [docs/](docs/README.md) | Technical documentation, project status, roadmap and design decisions. |
| [docs/research/](docs/research/README.md) | Preserved primary-source research and parity inventory. |
| [docs/adr/](docs/adr/README.md) | Records of meaningful architectural decisions. |
| [experiments/](experiments/README.md) | Optional, narrowly scoped investigations and historical results. |

Each directory currently documents its intended responsibility. Rust module files, the Cargo manifest and dependencies will be introduced only when the first implementation has been agreed.

## Development approach

Build a small, useful foundation first, then evolve it feature by feature. Research and tests accompany the actual feature rather than requiring a separate experiment for every framework capability. Add a spike only when a material unknown or security risk requires it. Prefer public Laravel Rust APIs, explicit boundaries and reviewable changes.

The repository remains private. Never commit real tenant records, credentials, secrets or production application data.

## Start here

- [Current project status and roadmap](docs/PROJECT_STATUS.md)
- [Source layout and foundational responsibilities](src/README.md)
- [Technical research report](docs/research/Rust_Tenancy_Technical_Research_Report.md)
- [Engineering collaboration rules](AGENTS.md)
