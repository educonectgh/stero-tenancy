# Project status

**Current phase:** P0 review / Phase 1 design (implementation not authorized or started)  
**Implementation:** documentation-only skeleton; no package code  
**Repository:** [educonectgh/rust-tenancy-lab](https://github.com/educonectgh/rust-tenancy-lab)

## Completed or observed

- Primary-source [research baseline](research/Rust_Tenancy_Technical_Research_Report.md) completed and merged in [PR #1](https://github.com/educonectgh/rust-tenancy-lab/pull/1). Tracks 130 grouped parity requirements, 103 source/test/config files and five community crates; it is not evidence of implemented parity.
- The first Laravel Rust 0.4.0 build and public-facade smoke test passed on [GitHub Actions](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/49876715550), using Rust 1.99.1. The experiment is retained in [PR #2](https://github.com/educonectgh/rust-tenancy-lab/pull/2); the committed-lockfile repeat was not completed. No tenancy functionality was tested by that build.
- The project owner chose to simplify: keep research and package implementation in the same private repository, develop incrementally, and use stand-alone experiments only for material uncertainties.
- Documentation skeleton merged in PR #3; no Rust package source, Cargo manifest or executable package tests exist on main at review.
- [Engineering specification](../SPEC.md) merged in [PR #4](https://github.com/educonectgh/rust-tenancy-lab/pull/4) on 2026-12-18. All 130 requirements remain unimplemented/unverified. Specification merge does not establish runtime feasibility or complete the P0 gate.
- [ADR-001](adr/0001-tenant-identity-and-model-contracts.md) proposes typed tenant identity and app-model contracts; awaiting owner review.
- [ADR-002](adr/0002-authorized-tenant-execution.md) proposes future-local authorized execution, explicit central/tenant boundaries, lexical restoration, limited propagation and freshness/admission semantics; awaiting joint owner review with ADR-001 in PR #5. No execution tests have run.

## Pinned research baseline

| Reference | Version / revision |
|---|---|
| Laravel Rust | [0.4.0](https://github.com/laravel/rust-framework/tree/4271251a0a4839c8698088f9e2f2137289a86450) |
| Stancl stable | [v3.10.1](https://github.com/archtechx/tenancy/tree/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526) |
| Stancl development | [v4 snapshot](https://github.com/archtechx/tenancy/tree/0b3ab816a0d32783e4a59768b637ceb4a19863fd) |

## Incremental roadmap

| Stage | Focus |
|---|---|
| 1. Foundation | Tenant identity and contracts, central registry, execution scope and lifecycle. |
| 2. Identification and integration | Tenant resolution, framework provider, lifecycle extensions and bootstrapping. |
| 3. Database tenancy | Structural isolation, provisioning and migrations, shared database and schema strategies, security tests. |
| 4. Cross-cutting resources | Cache, storage, sessions, authentication, queues, background jobs and events. |
| 5. Remaining parity | Advanced life cycle, synchronization, console and other documented v3/v4 behavior; engine-specific integrations. |
| 6. Stabilization | Complete parity evidence, security review, documentation, benchmarks where valuable, pilot and release decision. |

The [source directory](../src/README.md) describes the first responsibilities. Each stage is developed with relevant normal and adversarial tests. The original [P0 experiment plan](P0_EXPERIMENT_PLAN.md) remains a reference, not a mandatory separate gate.

## Next step

Review ADR-001 and ADR-002 together, the narrow E00 evidence, proposed E03 package tests and reproducible test route. Obtain owner approval of the P0 review gate and first Phase 1 implementation (including private crate/dependency configuration). Start with typed identity/canonical validation and a minimal synthetic registry, then authorized asynchronous scope with deterministic isolation and cleanup tests. No further up-front planning document is required by default.

## Open decisions

Final crate name, license and publication; concrete public API and crate topology; database enforcement and supported engines (including SQL Server); queue restoration strategy; migration and release policy. None is finalized by the skeleton.

Update this document following meaningful design changes or tested capabilities. Do not mark unimplemented or untested functionality as feature parity.
