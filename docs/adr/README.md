# Architecture decisions

Architecture Decision Records (ADRs) explain choices that are important to the public API, trust boundaries, maintainability or long-term compatibility. They are not required for every routine implementation detail.

Use the [ADR template](0000-template.md) when a meaningful choice needs review. Describe the problem, plausible alternatives, relevant evidence, decision and trade-offs. Mark a proposal as accepted only after owner review when the decision materially affects architecture, dependency or release policy. Supersede accepted decisions with a linked record rather than silently rewriting them.

- [ADR-001: Tenant identity and model contracts](0001-tenant-identity-and-model-contracts.md) — proposed, reconciled with the authorized foundation slice.
- [ADR-002: Authorized tenant execution and asynchronous scope](0002-authorized-tenant-execution.md) — proposed, reconciled with implementation.

- [ADR-003: Durable central registry and revisions](0003-durable-central-registry.md) — proposed, experimental SQLite adapter.

- [ADR-004: Durable admission, resource leases and conservative drain](0004-durable-admission-and-drain.md) — proposed, experimental SQLite safety boundary.

ADR-001 and ADR-002 replace the outdated proposals on PR #5 for joint review. No ADR has been accepted yet.

- [ADR-006: Shared PostgreSQL rows with role-bound admission](0006-shared-postgres-role-boundary.md) — proposed for owner review.
- [ADR-007: Driver-independent durable registry contracts](0007-driver-independent-durable-contracts.md) — proposed, first durable authority increment.
