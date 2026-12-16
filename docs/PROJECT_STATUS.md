# Project status

**Last updated:** 2026-12-16  
**Phase:** P0 — feasibility  
**Production implementation:** not started  
**Repository:** [educonectgh/rust-tenancy-lab](https://github.com/educonectgh/rust-tenancy-lab)

## Completed or observed

- Initial primary-source desk research completed: [baseline report](research/Rust_Tenancy_Technical_Research_Report.md).
- Report tracks 130 grouped parity requirements, 103 inspected source/test/config files and five community crate releases. It establishes a planning inventory, not runtime parity.
- Private GitHub repository created, connector access confirmed and initial README committed.
- Baseline documents and P0 plan reviewed and merged in [PR #1](https://github.com/educonectgh/rust-tenancy-lab/pull/1).
- P0-E00 build fixture and bounded CI workflow proposed on an experiment branch; see [E00 record](../experiments/records/E00.md). No execution outcome or lockfile is established yet.
- A previous workspace probe found no Rust, Cargo or PostgreSQL; network probes for toolchain/registry downloads timed out. The GitHub Actions runner route is planned, not yet demonstrated.

## Pinned research baseline

| Subject | Version | Revision |
|---|---|---|
| Laravel Rust | 0.4.0 | [4271251a0a4839c8698088f9e2f2137289a86450](https://github.com/laravel/rust-framework/tree/4271251a0a4839c8698088f9e2f2137289a86450) |
| Stancl stable | 3.10.1 | [c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526](https://github.com/archtechx/tenancy/tree/c4cf5dc6d557fb7404feb11a6ddfe0985ddd9526) |
| Stancl development | v4 development snapshot | [0b3ab816a0d32783e4a59768b637ceb4a19863fd](https://github.com/archtechx/tenancy/tree/0b3ab816a0d32783e4a59768b637ceb4a19863fd) |

Framework manifest declares Rust 1.99 and edition 2024; actual runner availability and exact toolchain need verification. No compiler, formal test suite, database test or benchmark has been executed for this laboratory.

## Next action

Execute P0-E00 on the proposed CI workflow. Preserve the generated lockfile and actual build evidence, commit the observed lockfile, and repeat the locked build. Once E00 has a reviewed result, proceed to P0-E01 to validate public provider registration and boot. Begin E02 only when E01 has a reviewed result or explicit blocker.

See [experiment plan](P0_EXPERIMENT_PLAN.md).

## Open decisions

- Final package name, license, publication and contribution policy.
- Scope and crate topology after E01–E05.
- Database enforcement and supported engine strategy, including SQL Server.
- Queue adapter/extension strategy, framework compatibility and upstream integration choices.
- Staged release and migration criteria.

None of these are final architecture approvals. No release or production migration is scheduled.

## Updating this document

Record phase, experiment IDs, actual status (planned / running / pass / fail / blocked / inconclusive), reviewer decision, next action, commit/PR/CI evidence and any material change in baseline. A previous static assertion does not become a runtime guarantee without an executed verification.
