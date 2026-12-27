# Phase 3b shared PostgreSQL acceptance

## Owner sign-off

On 27 December 2026, the project owner signed off DB-14 through DB-20 for the shared PostgreSQL 18.7 lab on Laravel Rust 0.7.0. The reviewed baseline is main at `c54b6e1b4c81e0e5315b631159ba366b36e466e0`. The approval covers the dedicated runtime role model, the checked shared-row catalog, and row-level security (RLS) for the declared fixtures. [Role boundary](adr/0006-shared-postgres-role-boundary.md) · [Phase 3a sign-off](PHASE_3A.md#owner-sign-off)

| Requirement | Accepted behavior and verification |
| --- | --- |
| DB-14 | Existing verified direct-row controls; typed CRUD and compound upsert on declared tables, scoped predicates plus RLS. |
| DB-15 | Direct child read; batch eager read through a compound owner/parent join; generated ancestor RLS; non-deferrable validated compound foreign key. Raw wrong-owner and orphan writes denied. |
| DB-16 | Automatic owner assignment to the custom column; explicit mismatch denied; owner, id and relationship keys immutable through update/upsert. |
| DB-17 | Only explicit global read-only declarations; ordinary owned model cannot opt out. Global lookup rejects RLS tables, nonordinary relations, runtime ownership and write privileges. Central provisioning stays outside runtime handles. |
| DB-18 | Scoped id existence, scoped text uniqueness, self exclusion, matching non-null compound unique constraint, synchronized duplicate-write race. |
| DB-19 | Existing synthetic raw CRUD, role, marker, cancellation and rollback controls repeated on 0.7.0; generated policies add restrictive defense against additional permissive policies. |
| DB-20 | Validated manifest, deterministic administrator migration DDL, direct/indirect policies and negative controls for missing policies, malformed and cyclic relationships, missing compound FK. |
| DB-21 / SEC-06/07 | The shared suite verifies durable admission, private native connections, transaction finalization, cancellation quarantine and scope checks. |

## Boundaries

The lab covers ordinary tables in PostgreSQL 18.7’s public schema with integer local IDs and text owner columns tied to dedicated restricted logins. Secondary rows carry their own owner and a non-null compound foreign key. The checked catalog supports declared relations and read-only global tables. Raw CRUD checks exercise the database policies directly under constrained synthetic roles. The catalog keeps native connections and transaction handles private.

Apply the generated DDL as a separate trusted migration principal. The policies enable and force RLS and tie the transaction-local marker to the authenticated role. Administrators audit the actual policy expressions, grants, triggers, functions, and schema semantics. Production deployment, other shared-database engines, credential rotation, and distributed or crash recovery require separate evidence.

## Verification

All seven Package CI jobs passed on the reviewed main commit. The PostgreSQL 18.7 job ran both shared-row test binaries on Laravel Rust 0.7.0, covering bound roles, missing and wrong scope, policy generation, and the ownership manifest. [Package CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52161730493) · [Shared-row tests](../tests/postgres_shared.rs) · [Ownership manifest tests](../tests/postgres_shared_schema.rs)

## Earlier CI evidence

[Package CI run 83](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52106080311) on `78f7b1785af0790bd1f28dd9c6674d7acf929648` passed both pinned SQLite/native-schema suites, driver-free tests/lint and the PostgreSQL 17.7 job including PostgreSQL Clippy. The PostgreSQL logs record one passing separate-database test, one passing legacy shared-row test and two passing strict manifest/schema tests, including the generated real policies and concurrent validation test. The overall run failed solely on rustfmt. This candidate run preceded the successful verification on main.
