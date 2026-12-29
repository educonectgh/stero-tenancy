# Publish the tenancy application integration

New applications receive a unified [TenancyConfig](../docs/TENANCY_CONFIG.md)
and a configured provider. The installer also publishes `src/models/tenant.rs`,
`src/models/domain.rs`, `src/routes/tenant.rs`, two native central schema
templates in `database/tenancy_migrations/central/`, and an empty
`database/tenant_migrations/` directory. Model and route modules are wired in
the supported entry point; the route is not implicitly mounted. The central
templates are staged outside the ordinary Laravel migration set until the
driver-independent registry is reviewed and explicitly selected. Neither
publishing nor provider boot executes database changes.

Existing customized config/provider/model/route/migration files are retained;
an older generated provider can continue operating in legacy mode. Upgrade
its config and provider together using the new templates; never silently replace
explicit authorization or register an additional provider.

Run the standalone command from this checkout. The installer builds independently
of the host, so it works before the host has any tenancy commands or config.

Use a Laravel for Rust 0.7.0 application with a direct `rust-tenancy-lab`
dependency that provides `provider::Tenancy`. Keep the default features or
enable `sqlite` (also enabled by `postgres`). For a new host, add the dependency
once and let Cargo update the host lockfile.

```sh
host=/absolute/path/to/host
cargo add --manifest-path "$host/Cargo.toml" --path "$PWD"
cargo run --locked --manifest-path installer/Cargo.toml -- tenancy:install "$host"
(cd "$host" && cargo run --locked -- list)
```

If the host already has the dependency, skip `cargo add`. Alternatively,
`cargo install --locked --path installer` provides the `rust-tenancy` binary.
From the host directory, run `rust-tenancy tenancy:install`.

## What changes

The installer reads Cargo metadata and edits the returned
`Application::configure()` chain in the [Laravel skeleton's src/app.rs](https://github.com/laravel/rust/blob/0.x/src/app.rs).
For a single-file host without `src/app.rs`, it looks in `src/main.rs`.
It generates an application-owned `src/providers/tenant_service_provider.rs`
and registers its `TenantServiceProvider` through `with_providers`. The
local provider delegates to the package console provider with Laravel's
native nested-provider hook. Developers can add application-specific
config, registration, and boot hooks to the local provider. The installer
declares a module pointing to `src/config/tenancy.rs`, and loads its
`configure` function through `with_config`. Other builder calls stay in place.

Expect `tenancy:install`, `tenancy:fleet` and `tenancy:run` in the command
list. The [generated config](templates/tenancy.rs) starts with UUIDv7 and
dedicated SQLite, empty tenant/permission lists, and no selected extensions.
Follow the [configuration guide](../docs/TENANCY_CONFIG.md)
to authorize specific commands. The standalone installer never boots the
application or performs database operations. The host's own
`cargo run --locked -- tenancy:install` remains the central schema command,
which requires an authorized schema adapter.

If the host command reports missing tenancy authority or a missing central
schema adapter, publishing succeeded but **installation authority was not
configured**. Register one authorized central schema implementation (the
application provider's `ConfiguredTenancyProvider::with_schema` integration, or the separately
reviewed configured central schema path). Verify operator authorization and
central database privileges instead of granting blanket database access. If
the operation failed or is unconfirmed, inspect the schema before retrying.
The named central connection and its independent `central_adapter` are
configuration policy only; neither grants permission to modify the database.

## Retries and limitations

Run against a trusted checkout with no concurrent edits. The installer recognizes
its own registration after formatting. It keeps existing provider and config files and
expects a visible `pub fn configure(config: &mut Config, env: &Env)` entry point.
Use Laravel's `Config` and `Env` types directly or import them by name from
`laravel::config` so the installer can check the signature before editing.
It stages each update in the destination directory. If writing the builder
fails after the config was created, fix the reported path and retry.
The installer leaves the host manifest and lockfile alone. On previously
installed hosts it replaces only the recognized installer-generated
direct provider expression. Custom or ambiguous direct registrations
(including a custom schema binding) require manual migration; it reports
a conflict before changing files.

Source layouts that construct the builder in a variable, a macro or a custom
factory are unsupported. Use direct provider and config registrations in the
returned chain. The installer cannot resolve arbitrary aliases or registrations
hidden in other functions. It recognizes a direct tenancy config callback
when its module points to `config/tenancy.rs` with `#[path]`. If it cannot
identify the file for an existing tenancy callback, it reports the ambiguity.
It rejects duplicate recognized registrations,
unparseable source and symlinks at managed paths.

Run `cargo test --locked --manifest-path installer/Cargo.toml` from the
package root. The tests create a disposable Laravel 0.7.0 application, build
it with a locked dependency graph, and run the real CLI before and after a
config edit and reinstall.
