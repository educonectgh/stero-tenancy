# Engineering collaboration rules

## Scope and ownership

This private repository is an experimental laboratory, not the eventual production package. The project owner retains authority over major architectural, dependency, licensing, product and release decisions. The immediate task is Phase P0, with disposable experiments only. Do not turn spikes into production components by default.

Build original, idiomatic Rust tenancy functionality targeting Stancl Tenancy v3 and v4 behavior; do not mechanically translate PHP or adopt an existing Rust tenancy crate as the architecture. Evaluate appropriate dependencies and upstream contributions on technical merit. No PHP or Go runtime is part of the target.

## Before substantial work

1. Read this file, [project status](docs/PROJECT_STATUS.md), relevant sections of the [research baseline](docs/research/Rust_Tenancy_Technical_Research_Report.md), accepted ADRs and the relevant experiment specification.
2. Inspect actual repository and CI state; avoid redoing completed work or relying on conversational memory.
3. Verify framework claims against primary sources, using pinned source versions. Distinguish source inspection, runtime observations, hypotheses, blocked tests and design proposals.
4. Define the hypothesis, alternatives, fixtures and acceptance criteria before writing an experiment. Limit changes to that investigation.

## Development and verification

- Target the exact pinned Laravel Rust 0.4.0 release and capture actual Rust compiler, dependency lockfile and CI run IDs when executable.
- Keep experiment code minimal, test normal and adversarial behavior, and make results independently reproducible. Never claim a compilation, test, benchmark or security property that was not executed and observed.
- Prefer public APIs and the native framework database stack. Do not use separate ORM stacks or undocumented internals to hide an integration gap.
- Tenant identity is not authorization. Require clear central and tenant capabilities, fail closed when scope is missing, and test concurrency, cancellation, transactions, stale handles, resource cleanup and queue restoration.
- Use synthetic fixtures only. Never commit private application data, credentials, tokens or secrets. Do not expose the private repo or alter its access policies.
- Keep changes small, focused and reviewed. Use a branch and a pull request. Record negative and inconclusive outcomes as carefully as successful ones.
- Update project status, experiment records, relevant parity IDs and ADR proposals with verified evidence; keep dated research intact rather than silently replacing past observations.
- Request owner approval for major architecture choices, dependency policy changes, release/publication, licensing and any production migrations. Routine research and bounded experiments can proceed independently.

## Completion gate

No production package implementation, full-parity claim or production migration until the P0 feasibility report and decision proposals are reviewed. No arbitrary deadlines. The quality of evidence is the gate.
