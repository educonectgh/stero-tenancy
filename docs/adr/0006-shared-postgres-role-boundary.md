# ADR-006: Shared PostgreSQL rows with role-bound admission

**Accepted on 27 December 2026 for the shared PostgreSQL 18.7 lab.** The original proposal and its follow-up below provide the design history. [Owner sign-off and verification](../PHASE_3B.md#owner-sign-off)

## Context

Phase 3b requires shared-row enforcement (DB-14–20 and SEC-06) without a second ORM. PR #27 is the merged first structural PostgreSQL slice on Laravel Rust 0.6.0. Its durable lease boundary can protect the lifetime of a shared-row operation; its separate databases do not themselves isolate rows in a shared database.

## Proposed decision

- Retain the trusted application grant, issuer/generation checks and SQLite-backed durable leases. Add a separate opt-in shared PostgreSQL catalog rather than relaxing the structural constructor's distinct-database constraint.
- Register distinct login roles, bound to complete canonical tenant IDs and stable across catalogs, with no elevated attributes or role memberships. Authenticate directly as the tenant-specific role. Do not grant a shared application login permission to switch to every tenant.
- Limit the catalog to explicitly declared ordinary public-schema tables. Check enabled and forced RLS and non-ownership on actual relations. In the first slice, the row owner column is tenant_role, mapped to the dedicated login, with a composite (tenant_role, id) key. Both the bound Laravel predicate and the server policy constrain each operation.
- Open a native guarded transaction and verify the effective role before setting tenancy.tenant_role locally. The marker helps distinguish missing transaction scope, but a role can set a custom parameter itself. The RLS expression must also match the authenticated session_user, with both USING and WITH CHECK. No native connection, arbitrary SQL or manual transaction handle escapes.
- Use the existing durable lease throughout checked operations and finalization. An uncertain outcome quarantines rather than retrying or recycling the mapping. No recovery protocol for PostgreSQL effects is inferred.

## Rejected alternatives and limits

- An application-only model filter cannot protect raw SQL or other access paths.
- A shared unrestricted login with a caller-controlled custom setting cannot establish the authenticated tenant's identity.
- A privileged login with SET ROLE memberships expands the blast radius; do not put elevated credentials on a runtime connection.

The role-per-tenant design has a provisioning and bounded-pool cost. Aggregate limits, credentials and rotation, transaction pooling, role/database placement and operational recovery need their own review. Runtime roles must never own protected objects or have DDL, TEMP, TRUNCATE, cross-tenant grants, privilege escalation or unsafe executable objects. The catalog checks role attributes and basic RLS flags, not the complete grants, policy semantics, constraints, triggers or search-path safety of arbitrary application schemas. Only tested direct-row operations on the synthetic fixture are proposed. No unrestricted raw SQL API, production support or Phase 3b completion.

## Evidence and follow-up

The PostgreSQL 17 primary documentation distinguishes row visibility/write policy expressions and owner/BYPASSRLS exceptions ([row security](https://www.postgresql.org/docs/17/ddl-rowsecurity.html)), SQL session authorization ([SET SESSION AUTHORIZATION](https://www.postgresql.org/docs/17/sql-set-session-authorization.html)), and transaction-local configuration ([configuration functions](https://www.postgresql.org/docs/17/functions-admin.html), [SET](https://www.postgresql.org/docs/17/sql-set.html)). These are source-level properties, not executed integration evidence.

The pinned Laravel Rust [connection and transaction implementation](https://github.com/laravel/rust-framework/blob/90557bbd313caab511cdeb703aea88b7e91d4214/crates/database/src/db/connection.rs) and [native PostgreSQL driver](https://github.com/laravel/rust-framework/blob/90557bbd313caab511cdeb703aea88b7e91d4214/crates/database/src/db/driver/postgres.rs) provide the actual connection/transaction APIs; no dependency upgrade.

Use the synthetic PostgreSQL 18.7 service and exact locked test command in tests/README.md. Verify direct A/B reads and writes, denied role and ownership changes, raw CRUD with missing/wrong markers, absence of a policy, unprotected table rejection, rollback and marker reset, retained handles, and cancellation with an old durable lease. DB-14 and DB-19 are partial until all acceptance cases are independently demonstrated. DB-15–18 and DB-20 remain pending. Do not mark 3a or 3b complete from this candidate.


## Proposed strict manifest extension on 0.7.0

The [Phase 3b review index](../PHASE_3B.md) supersedes this ADR's original direct-row-only implementation boundary for the completion candidate, not its security limits. A validated ownership graph declares custom owner columns, composite child ownership and explicit read-only globals. DDL comes from the manifest, is applied by an independent administrator, and generates matching restrictive and permissive policy predicates. The catalog checks the expected policy structure and non-deferrable composite constraints within guarded transactions. A trusted administrator must review the exact DDL and keep grants and executable objects safe; catalog metadata is not a certificate of policy semantics. The runtime remains unable to access arbitrary native handles. Owner review and exact CI remain required.
