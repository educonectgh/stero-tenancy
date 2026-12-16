# Disposable experiments

Every experiment starts with a hypothesis and acceptance criteria from the [P0 plan](../docs/P0_EXPERIMENT_PLAN.md). Keep experimental code and fixtures scoped to the individual ID, and do not treat lab code as a reusable production crate.

Suggested structure when work begins:

- `E00-framework-build/` — pinned build/CI preparation.
- `E01-package-provider/` — first public provider integration spike.
- `records/E00.md`, `records/E01.md` — outcomes and evidence.

Do not create binaries, Cargo workspaces or workflows just to make the repository look complete. They should arise from an explicit experiment. Use [record template](records/TEMPLATE.md) and update [project status](../docs/PROJECT_STATUS.md) on each verified outcome.

Use synthetic data only. Record reproducible commands and actual run evidence. Keep failing, blocked and inconclusive cases visible. No experiments have run yet.
