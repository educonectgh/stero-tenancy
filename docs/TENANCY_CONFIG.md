# Tenant configuration

The installer generates `src/config/tenancy.rs`. Replace its unselected
`TenancyProfile::default()` with a profile for your own models. For example,
with application-owned `School` and `SchoolDomain` implementing `TenantModel`
and `TenantDomain` and returning UUID keys:

```rust,ignore
use rust_tenancy_lab::{
    TenantKeyKind,
    persistent_registry::BuiltinIdGenerator,
    provider::{DatabaseAdapter, IdGeneration, TenancyProfile},
};

config.set(TenancyProfile::new::<School, SchoolDomain>(
    DatabaseAdapter::Postgres,
    TenantKeyKind::Uuid,
    IdGeneration::Builtin(BuiltinIdGenerator::UuidV7),
));
```

The selected engine is for **tenant** databases, not the central connection.
The central registry remains independently configured. No default database or
authority is inferred from the selected engine.

| Adapter | Required Cargo feature | Static reporting bindings |
| --- | --- | --- |
| `Sqlite` | `sqlite` | Absolute paths in `Tenancy.tenants` |
| `Postgres` | `postgres` | Typed PostgreSQL connections in `ServerTenancy.tenants` |
| `MySql` | `mysql` | Typed MySQL connections in `ServerTenancy.tenants` |
| `MariaDb` | `mysql` | Typed MariaDB connections in `ServerTenancy.tenants` |

When a profile is present, `tenancy:run` refuses unselected profiles, unavailable
features, mismatched engines, mixed adapters and connection URLs before calling
an application command. Leave the SQLite list empty for server engines. For
existing applications that do not yet supply a profile, the previous explicit
per-tenant binding behavior is preserved. A single profile selects one engine;
it does not automatically provision databases or change existing allocations.
Host-owned provisioning should use `RegisteredProvisioning::new_configured`
with the resolved profile: it checks the actual adapter capabilities and the
canonical tenant IDs while preserving central authorization. Explicit durable
fleet bindings remain host-owned; the profile does not grant fleet access or
construct privileged provisioning credentials.

## Models and IDs

Use actual Rust model types, not class-name strings. Your domain model's
`tenant_key()` refers to the tenant's key, not the domain record's own primary
key. `profile.tenant_id(&school)` and `profile.domain_id(&domain)` validate
the selected model type, key kind and optional namespace. In application
bootstrap use `profile.model_registry(source)` to bind the configured tenant
model to your existing central query source, then wrap it in the existing
issuer-bound registry. No automatic ORM querying, domain ownership inference,
or new authority is introduced.

Choose the key kind and generation policy to match your application's native
model and storage (including integer width and capacity for generated keys):

| ID-generation policy | Key kind |
| --- | --- |
| `IdGeneration::ModelAssigned` | Any supported kind; existing, manually supplied or DB-generated keys |
| `BuiltinIdGenerator::Uuid`, `UuidV7` | `Uuid` |
| `BuiltinIdGenerator::Ulid` | `Ulid` |
| `BuiltinIdGenerator::RandomInteger` | `SignedInteger` (nonnegative i64) |
| `BuiltinIdGenerator::RandomString { length }`, `RandomHex { bytes }` | `Text` |
| `IdGeneration::Custom(Arc::new(generator))` | Declared kind, including a custom tag |

Built-in generators are wrapped in `IdGeneration::Builtin`. For an existing
model key, map it using `tenant_id` and use explicit registry creation; for
generated IDs call `profile.create_generated(&registry, &metadata, attempts)`
inside existing central authorization. This uses the existing bounded collision
retry and registry uniqueness checks. The generator supplies unnamespaced
candidates of the configured kind; the registry applies a trusted optional
namespace (`with_namespace`). It does not persist or create an ORM model for you.
Selecting an ID policy never rewrites existing records or generates IDs during
lookup. A domain's independent primary key remains application-owned.

Static CLI bindings and exact command permissions use canonical key payloads
(for example lowercase UUID text or canonical integer strings), consistently
interpreted through the selected kind and namespace. Switching kinds or
namespaces on an existing deployment requires an explicit migration, not a
configuration-only conversion.
