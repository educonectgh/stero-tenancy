# Stero Tenancy

Stero Tenancy helps Laravel Rust applications keep tenant data separate.
It gives you a central registry for tenants and domains, explicit execution
scopes, and a provider that checks access before opening tenant resources.

Evaluate **0.1.0-alpha.2** with a fresh Laravel Rust 0.7.0
application on one trusted Linux host. Use synthetic data. This preview does
not cover production migrations, existing registries or multi-host deployments.
APIs and storage formats may change.

Application migrations may add nullable columns or columns with insert-safe defaults
to `tenants` and `domains`. Leave required fields, constraints and internal tables
unchanged. Domain labels follow the hostname through reorder and transfer.
Deleting a domain deletes its application data. Avoid storing tenant secrets there.

For application tests, enable the development-only [tenant testing helper](docs/TESTING.md).
Use `RefreshTenancy` to reuse migrated SQLite databases across tests with
automatic rollback. Factories, authenticated requests and database assertions
run without a database server.

## How access works

A domain or tenant ID identifies a candidate tenant. Your application decides
whether the caller may act for that tenant. Only then should it authorize a
tenant operation. Central work, such as managing the registry, requires
separate authorization.

The generated configuration uses UUIDv7 tenant keys and dedicated SQLite
databases. It starts with no authorized operators, tenant routes or command
grants. Installing the provider alone gives nobody access to tenant data.

## Quick start with SQLite

Use Rust 1.99 or newer and a fresh Laravel Rust 0.7.0 application with the
standard migration registration. Keep the application outside this checkout.
Start from a clean working tree so you can inspect the generated files.

### 1. Add the library and generate the integration

From the **Stero Tenancy checkout**, set the absolute path to your application.

```sh
host=/absolute/path/to/app
cargo add --manifest-path "$host/Cargo.toml" --path "$PWD"
cargo run --locked --features installer --bin stero-tenancy -- tenancy:install "$host"
cd "$host"
cargo run --locked -- list
```

Look for `tenancy:install` and `tenancy:migrate` in the application command
list. Review the provider, `src/config/tenancy.rs`, models, route module and
three central migrations. Tenant migrations belong in `database/migrations/tenant/`.
The installer previews its plan in an interactive terminal. Scripts can use
`--dry-run` or `--non-interactive --yes`. The installer publishes source files.
Run migrations separately from the application. See the [installer guide](installer/README.md)
for engine selection, tenant services and offline assistant guidance.

### 2. Prepare a private central database

Run the following from the **application root** as the approved operator.
Use a new directory outside any web root. If `mkdir` fails, stop and inspect
the path before continuing. Never reuse an existing store for this walkthrough.

```sh
mkdir -m 700 private && (umask 077 && touch private/central.sqlite)
id -u
```

In `src/config/tenancy.rs`, add the following inside `configure` just before
`config.set(tenancy)`. Keep the generated fleet and service selections. This example reserves the connection name
`central`. Replace `1000` with the approved operator's numeric UID before running
the application. Keep this setting under administrative control.

```rust
use laravel::config::database::{ConnectionConfig, SqliteOptions};

let private = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("private");
let central = ConnectionConfig::sqlite(
    SqliteOptions::new()
        .filename(private.join("central.sqlite"))
        .create_if_missing(false),
);
config.database.add_connection("central", central);

tenancy.database.central_connection = Some("central".into());
tenancy.protection_directory = private.join("protection");
tenancy.installation.install_uids = vec![1000];
```

Keep `private/` out of version control. Leave `private/protection` absent
for the first installation. The central database and each tenant database
must be distinct files.

### 3. Migrate and initialize the registry

Confirm the central connection points to the new file and stop other schema
writers. Run these **application commands** only in the disposable local app.
If Laravel reports a production environment, stop and check the application
configuration and database path before continuing.

```sh
APP_ENV=local cargo run --locked -- migrate --database central
APP_ENV=local cargo run --locked -- tenancy:install
```

The first command runs the application's registered central migrations,
including three from Stero Tenancy. Check that it succeeds before proceeding.
The second initializes protection for
the empty registry. Run the second command again to verify the existing
state. If initialization is interrupted or verification fails, stop workers
and preserve both the database and protection directory for recovery.
Never delete protection files to force a retry.

You now have an empty registry. Before serving tenant traffic, define your
application's authorization policy, provision separate tenant databases and
explicitly enable the routes or commands that should use them.
The generated `docs/tenancy/application.md` covers dedicated database
allocation, PostgreSQL writer permissions, the guarded tenant welcome route
and `stero-tenancy tenancy:migrate --preview`.

## Installing from crates.io after release

Run these commands in a
fresh application **instead of step 1**, then continue with step 2.

```sh
cargo add 'stero-tenancy@=0.1.0-alpha.2'
cargo install stero-tenancy --version '=0.1.0-alpha.2' --locked --features installer
stero-tenancy tenancy:install
cargo run --locked -- list
```

## Cargo features

| Feature | Purpose |
| --- | --- |
| `sqlite` (default) | Configured provider, SQLite and durable tenant execution |
| `installer` | Standalone CLI for generating application files |
| `postgres` | PostgreSQL native registry, durable execution, configured provider and tenant connections |
| `mysql` | MySQL and MariaDB native registry, durable execution, configured provider and tenant connections |
| `redis` | Laravel Rust Redis integration. Tenant-aware Redis resources also require a supported tenancy registry. |
| `inertia` | Laravel Rust Inertia integration with independent tenancy database selection |

With `default-features = false`, select `features = ["redis"]` for native
Laravel Rust Redis integration. Tenant admission and scoped Redis operations
require a registry-backed execution context. For the SQLite-backed resource
API, select `features = ["sqlite", "redis"]`.

Set `default-features = false` and select `postgres` or `mysql` for a
server-only build. Each selects its own driver. Enable `sqlite` explicitly for
SQLite-backed features such as the legacy registry or the SQLite queue transport.

Server databases require separate runtime credentials and reviewed privileges.
The SQLite walkthrough does not configure those permissions. In a source
checkout, see `installer/README.md` for server setup, `docs/TENANCY_CONFIG.md`
for tenant lifecycle and `docs/TENANT_COMMANDS.md` for command authorization.
For listener registration, payloads and dispatch order, see the
[tenancy events guide](docs/EVENTS.md).
Build the API reference locally with `cargo doc --locked --all-features --no-deps`.

## Release notes, security and license

See the [changelog](CHANGELOG.md) for preview features and limitations.
Contributors can find the development workflow in `CONTRIBUTING.md` in the checkout.

Report security issues privately to [educonectgh@gmail.com](mailto:educonectgh@gmail.com).
Follow the [security policy](SECURITY.md) and omit credentials and tenant data.

Choose either the [MIT License](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE).
