# Phase 6 lab support matrix

The regression candidate is `c8536eed1b41d8c7d0c8ff4396f196002307c957` on Linux x86-64 with Laravel Rust 0.7.0. The SHA-256 of `Cargo.lock` is `8299d1f5480ac29c455395164b421bddfc232069f15a8cd30f4a0ecf4256582a`. The matrix records executed lab configurations and their tested boundaries.

| Configuration | Regression evidence | Tested boundary |
|---|---|---|
| Driver-free, Rust 1.100.1 | 50 passed with `cargo test --locked --offline --no-default-features` | Scope, identity, routing, provider contracts and driver-free compilation. |
| Default SQLite, Rust 1.99.0 | 203 passed with `cargo +1.99.0 test --locked --offline` | Default feature set on the minimum supported toolchain. |
| SQLite with Inertia, Rust 1.100.1 | 204 passed with `cargo test --locked --offline --features inertia` | Local registry and tenant databases, guarded standalone SQLite queues, worker crash reconciliation, admin routes, scoped roles and media, first-party tokens, tenant browser sessions, and native Inertia with public production Vite assets. |
| PostgreSQL 18.7, Rust 1.100.1 | Nine tests passed across the PostgreSQL isolation, shared-row, schema, replica and TLS targets | Dedicated databases and schemas, restricted roles and shared-row RLS, verified TLS and credential rotation, and physical standby routing. |
| MySQL 9.7.4, Rust 1.100.1 | Three tests passed with `sh tests/support/test_mysql_replica.sh mysql`, using the `9.7.4.1` image | Dedicated database isolation, provisioning and physical replica routing. |
| MariaDB 12.3.4, Rust 1.100.1 | Three tests passed with `sh tests/support/test_mysql_replica.sh mariadb` | Dedicated database isolation, provisioning and physical replica routing. |
| Redis 7.4.12 Alpine, Rust 1.100.1 | Live test passed with `cargo test --locked --offline --features redis --test durable_admission res_04_ -- --ignored` | Named loopback connection, tenant cache and session isolation, scoped script and preservation of an unrelated queue key. |
| Local deployment lab, Rust 1.100.1 | `TENANCY_CONTAINER_ENGINE=podman sh examples/deployment_lab.sh` passed | Temporary SQLite registry, PostgreSQL and Redis together. Missing or invalid ports and either stopped service fail readiness. |
| SQL Server | Blocked (DB-11) | Laravel Rust 0.7.0 has no public native driver registration or SQL Server driver. |

The lockfile pins `rusqlite` 0.43.0 and `libsqlite3-sys` 0.40.0 with bundled SQLite 3.54.1, `tokio-postgres` 0.7.19, `mysql_async` 0.37.1, `redis` 1.8.6, and `inertia-laravel-rust` 0.1.2. The Inertia, session, monitoring and integration boundaries remain those in the [source guide](../src/README.md). The [deployment lab](../examples/DEPLOYMENT.md) uses disposable services and fixture credentials.

The default suite includes [synthetic crash recovery](../tests/recovery.rs). It interrupts a guarded worker during a tenant transaction, verifies rollback and reconciliation, and confirms that a fresh catalog can write again. The PostgreSQL run used the fixture setup and five test targets listed in [Package CI](../.github/workflows/ci.yml). The local run also passed `cargo fmt --all --check` and `cargo clippy --locked --offline --all-features --all-targets -- -D warnings`.

## Owner approval

On 2026-12-28, the project owner approved OPS-12 and FEAT-13–20 for the tested Linux lab based on the local regression evidence above. The owner authorized merging the Phase 6 PR with hosted CI skipped.

The broader Phase 6 gate still requires independent isolation review, comparative performance and resource measurements, a combined synthetic pilot, and a backup restore and rollback drill. SQL Server (DB-11) remains blocked. Hybrid tenancy (DB-23) and durable workflow resume (OPS-08) remain optional and outside the approved lab scope. [Phase gate](../SPEC.md#6-incremental-delivery-and-phase-gates) · [Remaining work](PROJECT_STATUS.md#remaining-full-parity-work)
