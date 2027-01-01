# Changelog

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
