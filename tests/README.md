# Package tests

## Local verification and Git workflow

Outgoing Standard checks package creation when `Cargo.toml` or `Cargo.lock`
changes. With Python 3.11+ available, it compares the two revisions and narrows
provably isolated `testing` feature changes to the tenancy testing suite.
Source-path selections still apply. Shared dependencies, other feature changes,
and unavailable or inconclusive comparisons retain broad Standard. Full remains
manual.

Run `npm ci` in each clone. Confirm `git config --local core.hooksPath` prints `.husky/_`. Use Conventional Commits such as `fix(scope): reject stale leases`, including for merges and amendments. Husky adds `[skip ci]` when missing.

- `./scripts/verify.sh quick` automatically checks staged content before commit.
- `./scripts/verify.sh standard` checks working changes against HEAD including untracked files. Husky automatically runs Standard against the outgoing tree, comparing each remote tip to its new tip. New branches use the fork point with the remote main branch or the whole tree when no base is available. Deletions of refs are skipped. Reproduce with `./scripts/verify.sh range <tip> <base>`.
- `./scripts/verify.sh full` manually verifies committed HEAD for releases, milestones, formal readiness, architectural transitions or explicit owner requests. It never runs automatically. Progress is visible in the terminal and saved to `target/verify/manual.log`. The last successful tree is reusable for 24 hours with matching tools and images. Remove `target/verify/passed` to force a fresh run.

[Selection rules](../scripts/affected.sh) combine affected suites across renamed, deleted and changed paths. Documentation and workflow edits use lightweight diff and syntax checks. Rust changes use affected Clippy and test targets. Shared database changes exercise the relevant engines. Unknown implementation changes select a broader Standard set and recommend manual Full. Run `bash scripts/test-selection.sh` to check mappings without compiling.

Use the smallest sufficient check during development. Avoid repeating checks unless diagnosing or verifying specific behavior. Never bypass hooks. Fix failures without weakening isolation or integrity. Hosted CI is disabled. Run `bash scripts/test-hooks.sh` for disposable Git smoke tests.

Linux prerequisites include Bash, flock, GNU tools, rustup, SQLite CLI, OpenSSL, /usr/bin/psql, rootless Podman and authenticated gh for the pinned Laravel Rust v0.7.0 archive. Prepare the local caches once.

Outgoing Standard and manual Full use rsync to refresh separate stable exports
of the selected Git tree. The verification lock protects exports and shared
installer binaries. Unchanged files retain their timestamps for Cargo. Changed
contents, mode changes and deletions follow the selected tree. Full uses jq to
locate the compiled native test harness.
Disposable application and SQLite files use the system temporary directory
or the caller's `TMPDIR`. Cargo artifacts stay in the checkout's target directory.

Full targets fifteen minutes and has a thirty-minute wall-clock limit. It stops
the checks after 29 minutes and 50 seconds, with the remaining time reserved for cleanup. A timed-out run
fails the release gate. Prepare the caches below before starting Full.
Full uses Cargo offline, including when generating temporary fixture lockfiles.
Full checks that the library and installer compile with preview SQLite support
on the minimum supported Rust 1.99.0 toolchain. All behavioral tests use
Rust 1.100.1. The default test run covers both `sqlite` and `native-schema`
because `sqlite` enables `native-schema`.
Generated installer applications use a separate Cargo target directory from
the test harness. Both levels use separate caches for the concurrent PostgreSQL and
MySQL-family stages.

### Standard timing and selector checks

Aim for 5–8 minutes on warm multi-service pushes. Cold builds and broad changes
can take longer. Standard has no deadline that skips tests or turns a timeout
into a pass. It always runs the selected checks, even on a warm build.
After package checks and any installer setup, PostgreSQL, MySQL-family and
Redis checks can overlap. MySQL and MariaDB run separately within one worker.
All workers must finish successfully. The stage log shows elapsed seconds.

Changes under `scripts/`, `.husky/`, support shell scripts and the deployment
lab run the Bash selector tests once in Standard. They compare exact package
and service selections and protect required filters against removal from the
base. TLS or standby helper changes also run PostgreSQL. Replica helper
changes run MySQL and MariaDB. Registry domain, URL and impersonation changes
include the domains suite alongside the core authorization tests.

For a local timing comparison, use the same nonempty outgoing range twice.
Check that the printed selection includes the intended suites and services.
The second run measures warm artifacts. A docs-only diff cannot measure
database performance.

```bash
base=$(git merge-base HEAD origin/main)
git diff --stat "$base" HEAD
time ./scripts/verify.sh range HEAD "$base"
time ./scripts/verify.sh range HEAD "$base"
```

### Preparing local caches

```sh
rustup toolchain install 1.99.0
rustup toolchain install 1.100.1 --component rustfmt,clippy
for image in postgres:18.7 mysql:9.7.4.1 mariadb:12.3.4 redis:7.4.2; do
    podman pull "docker.io/library/$image"
done
cargo fetch --locked
```

Full covers the package and installer, dedicated and shared databases, replication, TLS, Redis, recovery, migrations, fresh applications and examples. Fixtures use disposable loopback services. [Required filters](../scripts/required-tests.txt) retain historical phase coverage.

## Server-only runtime acceptance

Run from the package root after caching the crates and the relevant Podman
image. Each command starts one disposable loopback server, checks the locked
test dependency graph and runs exactly one ignored admission test. A missing
test, wrong dialect, extra driver or failed child process fails the run.

```sh
bash tests/support/server_runtime.sh postgres
bash tests/support/server_runtime.sh mysql
bash tests/support/server_runtime.sh mariadb
cargo test --locked --no-default-features --features sqlite --lib --test durable_admission --test domains
```

The three server runs disable defaults. PostgreSQL selects `postgres`.
MySQL and MariaDB select `mysql` and use separate typed connections.
The [shared admission test](../src/persistent_registry/native/admission_tests.rs)
keeps the registry and its recovery journal together across child processes.
The [server-only checks](../src/persistent_registry/native/server_runtime.rs)
run inside that same test.

| Case | Required evidence |
|---|---|
| R01 | Staged V5 migrations, restricted writer, protected registry and reopen |
| R02 | Dedicated tenant logins, overlapping IDs, duplicate and central binding rejection, authorized reports |
| R03 | Revision-scoped memory cache, conditional writes, locks and isolated flush |
| R04 | Live membership, Laravel request guard, cookie rotation, replay denial, revocation and logout |
| R05 | CSRF-protected multipart uploads, private directories, server-chosen names and bounded reads |
| R06 | Host and revision checks for signed URLs, scoped Vite assets |
| R07 | Database worker retry and callback authorization, guarded ID replay and post-commit sync events |
| R08 | Physical migrations, receipt replay, maintenance, cancellation, process exit and reviewed recovery |

Laravel's database worker uses a dedicated database on the selected engine.
The guarded ID tests use a process-local test broker and the real V5 replay
tables. Selecting the installed SQLite transport in a server-only build
must fail. Keep the separate combined matrix in `native_admission.sh` for
cross-driver, Redis and SQLite transport coverage.

## Isolated Cargo feature checks

Run `./scripts/check-features.sh` for the 12 locked build configurations on Rust 1.100.1. It checks the library with no defaults, with defaults, and with each of `persistence-deps`, `sqlite`, `postgres`, `mysql`, `redis`, and `inertia` selected individually. It also checks the `stero-tenancy` binary with `installer`.

Laravel Rust 0.7.0 requires an explicit driver when database support is enabled. The `native-schema` feature intentionally leaves driver selection to the consuming application. Standalone `native-schema` without a Laravel driver is unsupported by design. The matrix pairs `native-schema` with each of Laravel's SQLite, PostgreSQL, and MySQL driver features directly and requires the `stero-tenancy` package's `sqlite` feature to stay inactive in all three checks.

`persistence-deps` groups shared optional dependencies and must resolve without a concrete SQL driver. Selecting it by itself leaves persistent registries disabled.

The script reports three checks for each configuration.

1. Cargo's root feature list shows whether the `stero-tenancy` package's `sqlite` feature is active. `--no-default-features` disables automatic selection of the default feature. The root feature must stay inactive in the three `native-schema` combinations and the isolated `persistence-deps`, `postgres`, `mysql`, `redis`, and `inertia` checks.
2. Cargo's resolved normal and build dependency graph shows which concrete drivers are present. The script checks for `rusqlite` or `libsqlite3-sys` for SQLite, `tokio-postgres` for PostgreSQL, and `mysql_async` for MySQL. Each standalone `native-schema` combination and each isolated server feature must resolve only its selected driver.
3. `cargo check --locked` verifies that the selected library or binary compiles with the resolved features.

The script runs the entire matrix and exits nonzero if a check fails.

## Focused checks

[Phase 5A](phase5a.rs) exercises the Linux SQLite lifecycle lab. Run `cargo test --locked --test phase5a` or select an individual requirement with a filter such as `ten_12_`.

See the [Phase 4 evidence and reproduction commands](../docs/PHASE_4.md) for the 20 CI jobs and the opt-in live Redis test.

`cargo test --locked` runs the foundation, authority, typed identity/model, HTTP, and database integration suites plus compile-fail examples. The HTTP suites send requests through a Laravel Rust 0.4.0 application and use synthetic policy and registry adapters. Run `cargo test --locked --test database_isolation --test native_database_hooks` for the tenant SQLite boundary and the pinned framework's native transaction hook gap.

## What we test

- Tenant identifier validation, registry behavior and resolution errors.
- Initialization, termination, nesting and correct restoration after errors or cancellation.
- Concurrent tenant operations with strict identity isolation.
- Authorization: explicit central capability, missing scope, cross-tenant access and stale handles must fail safely.
- Actual Laravel Rust integration; database, cache, storage, session and queue isolation as each feature is introduced.
- Supported database strategies using real engine fixtures when engine behavior is the point of the test.

Prefer assertions that demonstrate a real requirement and negative cases that expose incorrect guards. Test our package, not every independent feature of the upstream framework.

## Fixtures and reproducibility

Use synthetic tenants A and B with overlapping local record IDs and distinct markers. Never use private customer or production data. Synchronize concurrency tests explicitly rather than relying on timing sleeps. Keep default tests practical and clearly label tests requiring external services.

Record exact commands, versions and CI outcomes. A successful compile or one passing case is not a claim of complete parity or security.

The authority tests use process-local synthetic issuers and generation snapshots; the multithreaded 1,000-operation test is a scope/admission fixture, not a real database load test. CI tests the exact locked package and records results.

The typed identity suite uses native/custom keys and a synthetic central Laravel Rust model with a non-default key column. It checks full identity equality, strict route parsing, registry mismatch/invalid records, and authorization across equal key payloads. Run `cargo test --locked --test typed_identity --test database_isolation`. These tests do not establish durable registry or domain ownership guarantees.

Run `cargo test --locked --test persistent_registry` for the durable central adapter. Tests use separate temporary SQLite files and independent registry handles/issuers, synthetic metadata, deterministic collision generators and deliberate synthetic corruption. They do not establish distributed tenant execution freshness or resource leases.

- `durable_admission.rs`: independent SQLite registry handles and issuers, stale grant/HTTP-policy races, revision-pinned resource handles, native transaction drain and cancellation/error quarantine across reopen. Same-process synthetic tests, not distributed production or crash-recovery proof. The existing locked package CI runs these tests automatically.

- `postgres_shared.rs`: synthetic shared PostgreSQL database, dedicated runtime logins, directly owned rows, overlapping IDs and equal-display canonical IDs; tests raw RLS controls and checked scope, transaction-local reset, policy/table denial and cancellation. Run `cargo test --locked --features postgres --test postgres_shared` with `TENANCY_POSTGRES_PORT` pointing to a fresh disposable PostgreSQL 18.7 service initialized using `tests/support/postgres_lab.sql`. Never apply this fixture to a production server. The PostgreSQL CI job runs the three isolation binaries on its own disposable service.


- `postgres_shared_schema.rs`: validated ownership manifest, real generated RLS policies on ordinary tables, custom owners, parent/child row and batch join controls, read-only global lookup, scoped validation and synchronized unique race; malformed manifests, missing policy/FK, raw inconsistent owner and orphan negatives. Start with a fresh disposable PostgreSQL 18.7 service provisioned by the fixture SQL (generated policies are installed by the test). Run `cargo +1.100.1 test --locked --features postgres --test postgres_isolation --test postgres_shared --test postgres_shared_schema`. Run `cargo +1.100.1 clippy --locked --features postgres --all-targets -- -D warnings` and keep all other CI gates. Never run the fixture against an existing or production database.


- `mysql_isolation.rs` runs separately against MySQL 9.7.4 and MariaDB 12.3.4. Use a fresh disposable server with the fixture root password, set `TENANCY_MYSQL_FLAVOR` to `mysql` or `mariadb` and `TENANCY_MYSQL_PORT` to the host port. Run `cargo test --locked --features mysql --test mysql_isolation -- --nocapture`. The suite creates and changes fixture accounts and databases. Never point it at a shared or production service.


- The PostgreSQL CI fixture starts a physical standby using `tests/support/start_postgres_standby.sh` and another isolated writer initialized with the same synthetic SQL. For the replica suite set `TENANCY_POSTGRES_PORT`, `TENANCY_POSTGRES_STANDBY_PORT` and `TENANCY_POSTGRES_OTHER_PORT`. Generate a fixture CA with `tests/support/enable_postgres_tls.sh`, export its path as `TENANCY_POSTGRES_CA`, and run `cargo test --locked --features postgres --test postgres_replica --test postgres_tls` against fresh fixtures.
- Run `sh tests/support/test_mysql_replica.sh mysql` and `sh tests/support/test_mysql_replica.sh mariadb` for the actual binary-log replication fixtures. Set `TENANCY_CONTAINER_ENGINE=podman` to use Podman. The helper creates and removes its own disposable containers and network.
