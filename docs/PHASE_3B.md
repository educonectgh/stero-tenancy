# Phase 3b — shared PostgreSQL completion candidate

## Scope and review gate

Laravel Rust is pinned to 0.7.0. PR #28 (commit 2c21a2d364b1f46753397255619ab5b12f5fa5cf) passed the five package CI jobs, including PostgreSQL 17.7; [CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52104761887). PR #29's upgrade (25f3645ae430542bc3a345a56ba5b1cdaf386d75) passed [Package CI](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52105463252). Those passes do not prove this new candidate. The current change adds the remaining explicitly declared shared-row APIs and tests; exact-head CI and owner review are mandatory before marking any acceptance row verified.

| Requirement | Candidate implementation and verification |
| --- | --- |
| DB-14 | Existing verified direct-row controls; typed CRUD and compound upsert on declared tables, scoped predicates plus RLS. |
| DB-15 | Direct child read; batch eager read through a compound owner/parent join; generated ancestor RLS; non-deferrable validated compound foreign key. Raw wrong-owner and orphan writes denied. |
| DB-16 | Automatic owner assignment to the custom column; explicit mismatch denied; owner, id and relationship keys immutable through update/upsert. |
| DB-17 | Only explicit global read-only declarations; ordinary owned model cannot opt out. Global lookup rejects RLS tables, nonordinary relations, runtime ownership and write privileges. Central provisioning stays outside runtime handles. |
| DB-18 | Scoped id existence, scoped text uniqueness, self exclusion, matching non-null compound unique constraint, synchronized duplicate-write race. |
| DB-19 | Existing synthetic raw CRUD, role, marker, cancellation and rollback controls repeated on 0.7.0; generated policies add restrictive defense against additional permissive policies. |
| DB-20 | Validated manifest, deterministic administrator migration DDL, direct/indirect policies and negative controls for missing policies, malformed and cyclic relationships, missing compound FK. |
| DB-21 / SEC-06/07 | Reuse durable tenant admission, private native connection, transaction finalization, cancellation quarantine and scope checks; rerun the existing PostgreSQL and other package suites. |

## Boundaries

The supported lab candidate is PostgreSQL 18.7 ordinary public-schema tables (integer local id, text owner identifying a dedicated restricted PostgreSQL login); a secondary row has its own owner column and non-null compound foreign key. No raw SQL, arbitrary joins, generic ORM eager loading, owner reassignment, child upsert, or tenant-wide unscoped capability escapes the checked handle. Global lookups are explicitly read-only. Global classification is a trusted central configuration choice, not a permission supplied by a request. Runtime roles and privileges must be provisioned securely; no production role or data is used. Do not use an arbitrary tenant-controlled table or column declaration.

Generated migration statements enable and force RLS, install a restrictive and a permissive policy with both USING and WITH CHECK, and use the authenticated role and transaction-local marker. The adapter checks policy names, shape, constraints and role properties; it does not attest arbitrary administrator-edited SQL policy expressions, triggers, functions, complete grants or physical schema semantics. Apply audited generated DDL and restrict DDL to the trusted migration principal. An explicit legacy constructor remains for existing direct-row audited schemas; use the strict manifest for new models. Non-PostgreSQL shared modes, production operations, credential rotation and distributed/crash recovery remain outside this slice.

## Checks

Run the synthetic suite as described in [tests/README.md](../tests/README.md), with a freshly provisioned disposable service. See [shared-row tests](../tests/postgres_shared.rs) and [manifest and schema tests](../tests/postgres_shared_schema.rs). The local editing environment lacked the Rust and PostgreSQL toolchain; do not treat source review or successful previous CI as new executed evidence. Preserve all mandatory checks. Hold Phase 3 sign-off until exact results and all remaining 3a/security/operational acceptance rows have been reviewed.

## First execution evidence

[Package CI run 83](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/52106080311) on `78f7b1785af0790bd1f28dd9c6674d7acf929648` passed both pinned SQLite/native-schema suites, driver-free tests/lint and the PostgreSQL 17.7 job including PostgreSQL Clippy. The PostgreSQL logs record one passing separate-database test, one passing legacy shared-row test and two passing strict manifest/schema tests, including the generated real policies and concurrent validation test. The overall run failed solely on rustfmt. The follow-up applies the precise reported formatting changes; a new exact-head CI run is required. No production execution or owner acceptance asserted.
