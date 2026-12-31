# Project documentation

This directory is the technical source of truth for the evolving package design. Keep documents useful, concise and close to the code they describe.

## Reading order

For the 0.1.0-alpha.1 preview, start with the [SQLite quick start](../README.md#quick-start-with-sqlite).
Then see [tenant configuration](TENANCY_CONFIG.md), [tenant commands](TENANT_COMMANDS.md)
and the [installer guide](../installer/README.md#secure-initialization).
See the [changelog](../CHANGELOG.md) for scope and [security policy](../SECURITY.md)
for private reporting.

- [Project status and incremental roadmap](PROJECT_STATUS.md) — current phase, observed progress and the next feature.
- [Phase 6 lab support matrix](PHASE_6.md) — verified configurations and pending sign-off.
- [Source responsibilities](../src/README.md) — initial design boundaries and first milestones.
- [Application integration guide](APPLICATION_INTEGRATIONS.md) — shared auth, billing, custom domains, HTTPS and failure recovery.
- [Research](research/README.md) — pinned framework and Stancl sources, parity inventory and limitations.
- [Architecture decisions](adr/README.md) — significant approved or proposed choices.

## Historical plans

The [initial feasibility plan](P0_EXPERIMENT_PLAN.md) documents the earlier experiment-led approach. It remains as research history and a catalog of questions that may be useful later. The project has since chosen a simpler, implementation-driven workflow; the individual experiments are not mandatory gates.

## Maintenance

Update the project status when meaningful progress is made. Record important design decisions, trade-offs and outcomes, but avoid duplicating the same roadmap or creating unnecessary reports. As APIs are actually implemented, add installation, configuration, usage, supported-feature and security guidance linked to verified tests.
