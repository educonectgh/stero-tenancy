# Changelog

## Unreleased

- Generated tenants and domain references use string keys up to 36 characters.
  Choose the format in `Tenant::id_generation()`. UUID v7 remains the default.
- Removed `BuiltinIdGenerator::RandomInteger` and integer installer choices.
  Direct UUID and ULID generators now return text identities. Review existing
  typed registry bindings before upgrading. Existing records are never rekeyed automatically.

## 0.1.0-alpha.2

- Run tenancy commands through the Laravel application and use the authorized
  Fleet service for tenant migrations.
- Generate three ordered central migrations and scaffold tenant auth
  migrations while preserving existing application edits and migration histories.
- Support compatible application columns on registry tables and preserve
  domain data through reorder and transfer.
- Add Laravel tenant testing fixtures with migrated SQLite databases and
  per-test rollback.
- Fence typed tenant cache reads and recover interrupted sync claims.

This preview still targets fresh Laravel Rust 0.7.0 applications on one trusted
Linux host. It has no supported upgrade path for existing registries.

## 0.1.0-alpha.1

First developer preview for fresh Laravel Rust 0.7.0 applications on one
trusted Linux host.

### Added

- A single `stero-tenancy` package with an optional installer CLI that generates
  the provider, configuration, tenant and domain models, routes and central migrations.
- UUIDv7 tenant keys by default, a central registry and explicit authorization
  boundaries for central and tenant operations.
- Dedicated SQLite, PostgreSQL, MySQL and MariaDB database integrations.
- Tenant-aware HTTP, console and queue integrations with application-defined
  policies. Generated routes and permissions start disabled.
- Lifecycle events for tenant database operations, fleet operations, and
  resource attachment, deletion and restoration.

### Limitations

This preview has no supported production upgrade path. Multi-host deployments
and migration of existing registries are outside its scope. Backward
compatibility of APIs and stored data is not guaranteed during the alpha.
