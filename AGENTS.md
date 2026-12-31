# Engineering collaboration rules

## Scope and ownership

This single private repository contains the preserved research and will evolve into the actual original Rust-native tenancy package for Laravel Rust. The human project owner retains authority over major architecture, dependency policy, licensing, publication and production migration decisions.

Achieve functional parity with identified Stancl Tenancy v3 and v4 behavior while using idiomatic Rust. Do not perform a PHP-to-Rust port or adopt another tenancy package as our architecture by default.

Stero Tenancy is a Laravel Rust package. Check the pinned Laravel Rust version's documentation and source before designing an integration. Reuse Laravel Rust APIs, conventions and extension points wherever they meet the requirement. Build or adopt a different solution only when Laravel lacks the capability or a concrete requirement calls for a different approach. Document the gap or tradeoff when introducing a parallel implementation.

## Local verification and Git workflow

Run `npm ci` after cloning to install Husky. Quick checks staged content before commits. Pre-push runs targeted Standard checks for affected functionality across the outgoing commits. Use the smallest sufficient check during development, reuse existing infrastructure, and let Husky enforce Git verification without repeating successful checks.

Full is manual only. Reserve `./scripts/verify.sh full` for releases, major milestones, formal readiness assessments, significant architectural transitions or explicit owner requests. Never run it automatically for ordinary commits, pushes or session completion. Keep formal acceptance requirements intact. Never claim an unexecuted check passed.

Keep updates and test summaries concise. Read detailed logs only to diagnose failures. Avoid repeated polling, file inspection, planning and review. For requested long Full runs, use terminal progress and `target/verify/manual.log`. Report actionable failures and stop once implementation and applicable verification are complete.

Use Conventional Commits, including for merges and amendments. Every message must include `[skip ci]`. Husky appends it when missing. Ordinary hosted CI stays disabled. Never bypass hooks with `HUSKY=0`, `--no-verify`, temporary removal or alternate Git configuration. Fix failures at their source and preserve correctness, tenant isolation and data integrity. See the [verification guide](tests/README.md).

## Practical workflow

For ongoing tenancy work, start with the [current handoff](docs/HANDOFF.md) for the next task and the owner's preferred workflow.

Keep user-facing replies brief. Lead with the result and include only material blockers, decisions, or next steps.

Never use Python to edit files. Use `apply_patch` for manual edits and the project's native tools for formatting or generation.

1. Read the [current status](docs/PROJECT_STATUS.md), [source responsibilities](src/README.md) and relevant [research](docs/research/README.md). Review actual repository and CI state.
2. Design the next small feature and define meaningful acceptance criteria; verify uncertain framework behavior against primary sources.
3. Implement and test the actual feature incrementally when requested. Use a focused optional experiment only if a material uncertainty or security risk requires it.
4. Keep changes reviewable and follow the current branch and push instructions. Document significant verified findings or architecture decisions; avoid unnecessary separate plans or reports.
5. Update status and parity evidence when meaningful progress is made.

Do not duplicate tests of upstream framework features when our own integrated tests provide the needed evidence. Distinguish documentation, source inspection, proposed design and executed tests. Never invent a successful build, test or security claim.

## Security and maintainability

- Tenant identity does not imply authorization. Require explicit central and tenant execution boundaries, fail securely on missing or conflicting scope, and prevent cross-tenant leakage.
- Test our actual async tenant scope, nesting, cancellation, stale connections, transaction and resource lifetimes, queued job restoration and relevant failure cases.
- Prefer public APIs and the framework's native database stack. Do not use a second ORM or hidden fallback to mask integration gaps.
- Use synthetic fixtures only; no production records, private application data, credentials or secrets.
- Maintain exact baseline versions as appropriate and review compatibility before upgrades. Keep research dated and do not silently overwrite historical conclusions.
- Do not publish, make the repository public, change licensing or migrate production applications without explicit owner authorization.

## Current task

The owner authorized the freshness-aware execution foundation, typed tenant identity/model contracts and experimental persistent central registry, opt-in durable admission and resource fencing, ADR updates, focused synthetic security tests and CI. Keep subsequent expansion reviewable; do not claim phase completion without the specification evidence or advance into new resource strategies without owner review of unresolved security gates.
