# Reporting a security issue

Email [educonectgh@gmail.com](mailto:educonectgh@gmail.com) privately.
Keep vulnerability details out of public issues, discussions and pull requests.

Include the following information if available.

- Stero Tenancy version or commit, Laravel Rust version, enabled features
  and database engine.
- The operation, caller permissions and expected tenant or central scope.
- Minimal steps using synthetic tenants, what you observed and the impact.
- Whether the issue involves cancellation, retries, stale workers or recovery.

Remove passwords, tokens, connection strings and customer data. Do not attach
database dumps, protection files or production logs. If you suspect an
isolation failure, pause affected work and preserve the registry and protection
state together. Do not delete or recreate either to resume operation.

## Preview scope

The 0.1.0-alpha.1 preview targets fresh installations on a single trusted
Linux host. Please report any unexpected cross-tenant access, permission
bypass or loss of isolation, even if you are unsure of the cause.
