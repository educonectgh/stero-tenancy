# Complete Laravel Rust Native Tenancy — Phased Implementation

Repository: /home/stero/Projects/rust-tenancy-lab

PR #77 was merged into main at commit f7cc877.

Start from the latest main, accounting for subsequent changes.

## 1. Mission

Complete our existing Rust-native tenancy package for Laravel Rust.

Deliver a single, coherent public tenancy experience with native
durable tenant management as the default.

Achieve functional parity with the identified Stancl Tenancy v3
and v4 capabilities through idiomatic Rust and Laravel Rust's
native infrastructure.

We are continuing an existing implementation.

The foundation, research and architectural direction have already
been established.

We are now in the implementation, integration, consolidation and
verification stage.

## 2. Mandatory execution directive

Go directly into implementation of the requested phase.

Do not:

- Produce another master plan.
- Restart architectural research.
- Reassess previously approved decisions without new evidence.
- Rebuild established foundations.
- Repeat reviews of unchanged implementations.
- Create unnecessary planning documents.
- Create pull requests.
- Introduce unnecessary compatibility layers.
- Implement every phase simultaneously.
- Expand the scope beyond the requested phase.
- Stop after producing recommendations or an implementation plan.

Perform only the focused investigation and design necessary to
complete the current phase correctly.

Use existing documentation and implementation as the starting point.

Complete one phase at a time.

At the end of each phase, verify the result, commit the completed
changes directly to main and report the outcome.

Wait for my instruction before starting the next phase.

## 3. Mandatory reuse of existing foundations

This is the highest-priority implementation requirement.

We have already implemented substantial tenancy infrastructure.

Preserve and reuse that investment.

Before writing new functionality, locate the existing responsible
implementation and its relevant tests.

Apply the following decision order:

| Existing state | Required action |
|---|---|
| Complete and correct | Reuse without modification |
| Complete but disconnected | Integrate |
| Partially implemented | Complete the missing behavior |
| Duplicated | Consolidate |
| Incorrect | Fix the responsible implementation |
| Obsolete | Remove after verifying its replacement |
| Genuinely missing | Implement |
| Implemented but unverified | Verify |

Do not create a new implementation when an existing one can
reasonably be extended.

Do not duplicate capabilities already provided by:

- Our existing tenancy package.
- Laravel Rust.
- Rust's standard library.
- Existing approved dependencies.

Prefer extending the responsible type, module or function.

Refactor existing code when doing so improves ownership,
correctness or architectural simplicity.

Introduce a new module, dependency, abstraction or public API only
when justified by a demonstrated requirement.

Removing an old public operating mode does not mean deleting
the underlying functionality it provides.

Preserve valuable functionality regardless of where it was
originally implemented.

Measure progress by completed behavior, eliminated duplication,
verified correctness and improved developer experience.

Do not measure progress by the amount of new code written.

## 4. Established architectural decisions

The following decisions are owner-approved.

Do not repeatedly request confirmation for them.

### One public tenancy experience

The final package must provide:

- One standard native tenancy authority.
- One installation experience.
- One coherent configuration model.
- One consistent tenant lifecycle.
- One authoritative runtime execution mechanism.
- Native Laravel Rust database integration.

Developers configure their application requirements.

They should not have to understand internal authority providers,
experimental registry versions or development stages.

### NativeDurable

NativeDurable is the intended final internal architecture.

Make native durable tenant management the default once the
documented readiness requirements are satisfied.

Avoid exposing an authority selection option when only one
public implementation is supported.

Preserve explicit database initialization and administrative
authorization.

### HostOwned

HostOwned is not a required permanent public operating mode.

Reuse its existing functionality and security guarantees.

Integrate or consolidate its responsibilities into the native
architecture.

Remove unnecessary public configuration, duplicate implementation
paths and obsolete abstractions once their replacements are verified.

Do not maintain HostOwned solely for backward compatibility.

### NativeStaging

NativeStaging is an intermediate development mechanism.

Reuse its existing registry, database integration, initialization
and verification capabilities.

Retain useful administrative and diagnostic functionality in
appropriate internal modules or tooling.

Remove unnecessary staging-specific public configuration when
the native architecture is ready.

### Pre-release compatibility

This is a private, pre-release package.

There is no requirement to preserve obsolete experimental APIs,
configuration structures or intermediate implementations solely
for backward compatibility.

Breaking changes are acceptable when they improve the final
architecture, correctness or developer experience.

Avoid unnecessary:

- Compatibility wrappers.
- Deprecated aliases.
- Legacy configuration modes.
- Historical implementation adapters.
- Speculative extension points.
- Parallel authority implementations.
- Feature flags for abandoned experiments.

Update existing repository consumers directly.

Preserve data integrity, meaningful application behavior and
required security guarantees.

Do not silently discard existing data or reinterpret historical
database state.

Do not build legacy migration infrastructure for hypothetical
consumers.

Establish actual requirements before implementing transitional
functionality.

## 5. Existing foundation to preserve

Reuse the existing implementation of the following capabilities
wherever applicable.

### Core

- Typed tenant identities.
- Tenant model contracts.
- Tenant metadata.
- Central and tenant execution scopes.
- Async tenant context.
- Authorization.
- Freshness and revision validation.
- Nested execution.
- Lifecycle management.

### Persistence

- Persistent central registry.
- Native central registry.
- Existing database schemas.
- Published migration templates.
- Tenant and domain persistence.
- Execution and operation leases.
- Durable operation receipts.
- Pending reservations.
- Maintenance state.
- Recovery and reconciliation.
- PR #77 metadata protection.

### Database and resources

- Laravel Rust database integration.
- Central connection resolution.
- Tenant database management.
- Connection pools.
- Transactions.
- Provisioning.
- Fleet management.
- Resource cleanup.
- Existing isolation strategies.
- Implemented tenant resource integrations.

### Framework integration

- Service provider.
- Application configuration.
- Tenant identification.
- Middleware.
- Queue integration.
- Worker lifecycle.
- Tenant commands.
- Tenant migrations.
- Installer.
- Application scaffolding.

### Verification

- Foundation tests.
- Unit and integration tests.
- Database fixtures.
- Local verification scripts.
- Disposable development services.
- Installer tests.
- Framework integration tests.

This list identifies existing areas to reuse.

It does not imply that every capability needs modification or
that every capability is already complete.

## 6. Repository and engineering requirements

Read the applicable repository instructions.

Consult the relevant sections of:

- AGENTS.md
- docs/PROJECT_STATUS.md
- docs/DURABLE_AUTHORITY_READINESS.md
- docs/NATIVE_CENTRAL_REGISTRY.md
- docs/TENANCY_CONFIG.md
- docs/TENANT_COMMANDS.md
- src/README.md
- Relevant ADRs and specifications.
- Existing parity evidence.
- Relevant verification workflows.

Do not reread the entire research archive for every phase.

Consult additional research only where an unresolved implementation
question requires it.

Engineering principles:

- Use idiomatic Rust.
- Prefer Laravel Rust public APIs.
- Preserve the framework's native database stack.
- Do not introduce a second ORM.
- Preserve approved dependency versions.
- Avoid speculative abstractions.
- Prefer clear ownership.
- Keep public APIs small and intentional.
- Fix root causes.
- Avoid unrelated refactoring.
- Use apply_patch for manual edits.
- Never use Python to edit files.
- Use synthetic fixtures and disposable local infrastructure.

Do not perform a PHP-to-Rust port.

## 7. Avoid repetitive planning and reviews

Treat previously reviewed, tested and merged functionality as
the established baseline.

PR #77 and earlier completed work do not require another general
review without new evidence.

For each phase:

1. Inspect the relevant existing implementation.
2. Identify the immediate missing behavior.
3. Implement or integrate it.
4. Run the applicable tests.
5. Inspect the changed code and affected integration boundaries.
6. Correct confirmed problems.
7. Commit the verified result.
8. Report completion.

Do not repeat the same review after successful verification
unless something relevant changes.

Reuse previous verification evidence where it remains applicable.

When existing behavior is affected by new integration, verify
the affected behavior.

Do not require separate planning, implementation and review
sessions for routine changes.

Reserve additional independent review for genuinely significant
unresolved architecture, concurrency, persistence or security
decisions.

Perform one comprehensive final readiness assessment before
native-default activation.

## 8. Git workflow — direct to main

The owner authorizes direct integration into main for this work.

This instruction supersedes the usual branch and pull-request
workflow for these implementation phases.

- Work from the latest main.
- Do not create pull requests.
- Do not create unnecessary feature branches.
- Commit verified phase changes directly to main.
- Push completed commits to origin/main.
- Use clear, conventional commit messages.
- Keep commits focused and understandable.
- Preserve unrelated user changes.
- Never force-push.
- Never rewrite shared Git history.
- Never discard unrelated work.
- Do not bypass repository protections.
- Do not push incomplete or failing changes.

If remote main changes during implementation, integrate the latest
changes safely and repeat affected verification before pushing.

If main is protected against direct updates, report the actual
restriction without attempting to circumvent it.

Always include `[skip ci]` in commit messages and skip hosted CI.
Let Husky run Quick before commits and affected Standard checks before pushes.
Reuse a passing local run for a push of the exact tree already tested.
If any required check fails or cannot run, report it before proceeding.

## 9. Application correctness requirements

Preserve the existing tenancy guarantees throughout every phase.

- Tenant identification and authorization remain separate.
- Central and tenant operations have explicit execution contexts.
- Tenant operations require current authorization.
- Tenant lifecycle and revision changes are respected.
- Database connections belong to the intended tenant.
- Transactions remain within their intended execution scope.
- Resources are released correctly.
- Background jobs restore the appropriate tenant context.
- Long-running workers do not retain previous tenant state.
- Interrupted operations preserve consistency.
- Administrative operations require appropriate permission.
- Unresolved operations require appropriate reconciliation.
- Database credentials and sensitive configuration remain protected.

Preserve the initialization, metadata consistency and recovery
guarantees introduced by PR #77.

No automatic fallback to a different authority, database or tenant.

Do not weaken these requirements to simplify implementation.

------------------------------------------------------------
PHASE 1 — Complete native database resource integration
------------------------------------------------------------

Objective:

Connect the existing native durable authority to our existing
database resource management infrastructure.

Start with the existing V5 admission implementation.

Reuse the existing connection, transaction, resource ownership
and database management capabilities.

Complete the missing integration for:

- SQLite.
- PostgreSQL.
- MySQL.
- MariaDB.

Allow central and tenant databases to use independently selected
supported drivers.

Verify:

- Tenant lifecycle validation.
- Current revision validation.
- Connection acquisition and release.
- Connection pool ownership.
- Transaction lifetime.
- Nested execution.
- Async cancellation.
- Application context restoration.
- Tenant suspension and deletion.
- Concurrent lifecycle changes.
- Existing resource lifetime guarantees.

Do not implement another database management framework.

Acceptance criteria:

- All four dedicated tenant database drivers operate through
  native tenant admission.
- Supported central and tenant driver combinations work together.
- Existing connection and transaction management is reused.
- Database resources remain associated with the correct tenant.
- Existing database behavior remains functional.
- Relevant integration tests pass.

Preserve the existing public activation restriction until the
remaining readiness requirements are complete.

Suggested commit:

feat(tenancy): integrate native admission with existing database resources

Complete Phase 1 only and stop.

------------------------------------------------------------
PHASE 2 — Integrate existing provisioning and fleet management
------------------------------------------------------------

Objective:

Connect the native durable registry to existing provisioning,
tenant lifecycle and fleet management capabilities.

Reuse the existing implementations of:

- Tenant creation.
- Database creation.
- Provisioning.
- Tenant migrations.
- Pending reservations.
- Tenant activation.
- Pool allocation.
- Pool replenishment.
- Resource cleanup.
- Maintenance.
- Tenant deletion.
- Operation receipts.
- Administrative lifecycle operations.

Implement only missing coordination, persistence and integration.

Verify:

- Successful tenant provisioning.
- Interrupted and incomplete provisioning.
- Repeated operations.
- Resource cleanup.
- Application restart behavior.
- Persistent lifecycle state.
- Existing operation receipt behavior.

Acceptance criteria:

- Provisioning operates through the native registry.
- Incomplete provisioning does not activate tenants prematurely.
- Fleet operations use the existing authoritative tenant state.
- Existing lifecycle guarantees remain intact.
- Duplicate functionality is consolidated where appropriate.
- Relevant tests pass.

Suggested commit:

feat(tenancy): integrate native authority with provisioning and fleet

Complete Phase 2 only and stop.

------------------------------------------------------------
PHASE 3 — Unify application runtime integration
------------------------------------------------------------

Objective:

Connect existing application runtime entry points to the same
native tenant authority.

Reuse existing:

- Laravel Rust service provider.
- Configuration infrastructure.
- Tenant identification.
- HTTP middleware.
- Database integration.
- Queue dispatch.
- Background job execution.
- Worker lifecycle.
- Tenant commands.
- Tenant migrations.
- Lifecycle operations.
- Existing supported tenant resource integrations.

Do not create alternative middleware, queue or command systems.

Complete the missing connections between existing functionality
and the native authority.

Verify:

- Tenant initialization and cleanup.
- Central execution.
- Nested tenant execution.
- Queued job restoration.
- Worker reuse.
- Changed tenant revisions.
- Failed jobs and retries.
- Application cancellation.
- Tenant resource cleanup.

Acceptance criteria:

- Supported runtime entry points share the authoritative registry.
- Applications do not need to construct internal tenancy
  infrastructure manually.
- Existing supported runtime behavior remains functional.
- Tenant context is correctly established and released.
- Relevant integration tests pass.

Keep the implementation available through internal integration
paths until final public activation is approved.

Suggested commit:

feat(tenancy): unify runtime integrations under native authority

Complete Phase 3 only and stop.

------------------------------------------------------------
PHASE 4 — Complete reliability and recovery requirements
------------------------------------------------------------

Objective:

Complete the outstanding reliability and operational consistency
requirements using the existing persistence and recovery foundation.

Reuse PR #77's implementation and verified behavior.

Do not repeat completed registry verification unnecessarily.

Address only unresolved requirements involving:

- Concurrent database operations.
- Transaction consistency.
- Application cancellation.
- Application restarts.
- Worker restarts.
- Interrupted operations.
- Incomplete provisioning.
- Administrative recovery.
- Operational state reconciliation.
- Resource lifetime after recovery.
- Multiple application processes.

Use existing test fixtures wherever possible.

Use disposable local application instances and synthetic data.

Distinguish simulated failure tests from actual process-level
verification.

Document the deployment environments supported by the implementation.

Obtain owner review before introducing genuinely new distributed
coordination architecture.

Acceptance criteria:

- Applicable outstanding recovery requirements are satisfied.
- Existing consistency guarantees remain intact.
- Interrupted operations have defined recovery behavior.
- Application resources respect current authoritative state.
- Supported deployment environments are documented.
- Relevant reliability tests pass.

Suggested commit:

feat(tenancy): complete native runtime reliability and recovery

Complete Phase 4 only and stop.

------------------------------------------------------------
PHASE 5 — Consolidate implementations and remove legacy burden
------------------------------------------------------------

Objective:

Simplify the implementation around the single native authority.

Inspect existing historical implementations and remove unnecessary
duplication after their responsibilities have been incorporated.

Address:

- HostOwned-specific implementation paths.
- NativeStaging-specific implementation paths.
- Redundant authority abstractions.
- Obsolete configuration structures.
- Duplicate persistence mechanisms.
- Unnecessary adapters.
- Historical experimental APIs.
- Unused dependencies.
- Obsolete tests and fixtures.

Preserve useful internal functionality.

Do not delete working capabilities simply because they originated
in an earlier implementation.

Do not build unnecessary historical compatibility infrastructure.

Where real existing data requires preservation, establish the minimum
appropriate transition mechanism.

Where historical experimental stores are unsupported, reject them
explicitly and safely.

Retain required operational and administrative functionality.

Do not remove the only functioning public runtime before its
replacement is ready.

Acceptance criteria:

- No unnecessary parallel implementations remain.
- Valuable existing capabilities have been preserved.
- Redundant abstractions have been consolidated.
- Required application data remains protected.
- Existing supported functionality passes verification.
- Remaining transitional code has a documented purpose.

Suggested commit:

refactor(tenancy): consolidate authority implementations and remove obsolete paths

Complete Phase 5 only and stop.

------------------------------------------------------------
PHASE 6 — Simplify the public API and developer experience
------------------------------------------------------------

Objective:

Prepare one coherent public tenancy experience.

Simplify existing:

- Public Rust types.
- Public exports.
- Configuration.
- Service provider registration.
- Installer templates.
- Application scaffolding.
- Published migrations.
- CLI commands.
- Error messages.
- Documentation.
- Examples.

Remove unnecessary public exposure of:

- HostOwned.
- NativeStaging.
- NativeDurable mode selection.
- Experimental registry generations.
- Internal authority construction.
- Internal admission implementation choices.
- Redundant configuration switches.

Coordinate final removal of transitional configuration with
Phase 7 activation where necessary.

Do not introduce a new public configuration system if the existing
one can be simplified.

The intended developer workflow is:

1. Install the package.
2. Publish configuration and migrations where required.
3. Configure database connections and tenancy strategy.
4. Run migrations.
5. Complete explicit initialization.
6. Create tenants.
7. Use tenancy through Laravel Rust.

Developers should not need to understand internal authority modes,
registry generations or implementation stages.

Acceptance criteria:

- Public configuration is minimal and understandable.
- Installer templates reflect the intended architecture.
- Examples demonstrate ordinary application usage.
- Applications do not manually assemble internal infrastructure.
- Existing supported configuration responsibilities are preserved.
- Installer and scaffold tests pass.

Suggested commit:

refactor(tenancy): simplify public configuration and installation

Complete Phase 6 only and stop.

------------------------------------------------------------
PHASE 7 — Final verification and native-default activation
------------------------------------------------------------

Objective:

Complete one comprehensive readiness assessment and enable the
native authority as the default when all applicable requirements
are satisfied.

Reuse valid verification evidence from previous phases.

Run the final integrated verification suite against the completed
implementation.

Verify all 16 dedicated database combinations:

| Central / Tenant | SQLite | PostgreSQL | MySQL | MariaDB |
|------------------|--------|------------|-------|---------|
| SQLite           | Yes    | Yes        | Yes   | Yes     |
| PostgreSQL       | Yes    | Yes        | Yes   | Yes     |
| MySQL            | Yes    | Yes        | Yes   | Yes     |
| MariaDB          | Yes    | Yes        | Yes   | Yes     |

Verify other supported resource strategies across their applicable
database combinations.

Use disposable local database services.

Run applicable:

- Formatting.
- Strict Clippy.
- Compilation.
- Default-feature tests.
- No-default-feature tests.
- All-feature tests.
- Supported feature combinations.
- Environment-dependent tests.
- Ignored tests with their required infrastructure.
- Database integration tests.
- Registry tests.
- Provider tests.
- Installer tests.
- Published migration tests.
- Application scaffold tests.
- Queue and worker tests.
- Relevant Redis tests.
- Lifecycle tests.
- Reliability and recovery tests.
- Required data transition tests.

Do not claim successful verification for skipped or unavailable
requirements.

Resolve confirmed implementation problems.

When all applicable readiness requirements are satisfied and final
activation receives owner approval:

- Make native durable authority the default.
- Remove the unconditional NativeDurable boot rejection.
- Remove remaining unnecessary authority-selection configuration.
- Remove remaining obsolete activation paths.
- Preserve explicit initialization requirements.
- Verify normal application startup.
- Verify incomplete installation errors.
- Verify the complete fresh application workflow.
- Update final developer documentation.

Run the affected verification again after activation.

Acceptance criteria:

- One public tenancy experience.
- Native durable authority is the default.
- No unnecessary public authority selection.
- No application-owned authority implementation requirement.
- No unnecessary legacy compatibility burden.
- Existing functionality is preserved.
- Native resource management is fully integrated.
- Applicable release gates have executed evidence.
- Fresh Laravel Rust applications can install and use the package.
- No unresolved critical correctness or security findings remain.

If a mandatory requirement remains unresolved, preserve the
activation restriction and identify the precise blocker.

Suggested commit:

feat(tenancy): enable native durable tenancy as the default

Complete Phase 7 and provide the final readiness report.

------------------------------------------------------------
10. Verification policy for individual phases
------------------------------------------------------------

Use focused checks during implementation.

Do not run the entire project verification matrix after every
small change unless the affected behavior requires it.

For each phase:

- Run formatting and relevant compilation checks.
- Run affected existing tests.
- Extend existing coverage for new behavior.
- Run applicable integration tests.
- Run relevant environment-dependent tests.
- Inspect the final diff.
- Resolve introduced failures.
- Verify that the changes do not leave main in a broken state.

## Local verification and Git workflow

Run `npm ci` after cloning to install Husky. Quick checks staged content before commits. Pre-push runs targeted Standard checks for affected functionality across the outgoing commits. Use the smallest sufficient check during development, reuse existing infrastructure, and let Husky enforce Git verification without repeating successful checks.

Full is manual only. Reserve `./scripts/verify.sh full` for releases, major milestones, formal readiness assessments, significant architectural transitions or explicit owner requests. Never run it automatically for ordinary commits, pushes or session completion. Keep formal acceptance requirements intact. Never claim an unexecuted check passed.

Use Conventional Commits, including for merges and amendments. Every message must include `[skip ci]`. Husky appends it when missing. Ordinary hosted CI stays disabled. Never bypass hooks with `HUSKY=0`, `--no-verify`, temporary removal or alternate Git configuration. Fix failures at their source and preserve correctness, tenant isolation and data integrity. See the [verification guide](../tests/README.md).

Phase 7 also requires
the complete integrated readiness assessment.

Do not postpone known correctness problems until Phase 7.

------------------------------------------------------------
11. Documentation policy
------------------------------------------------------------

Update existing documentation when implementation changes require it.

Maintain:

- docs/PROJECT_STATUS.md
- Existing architecture decisions.
- Relevant implementation documentation.
- Existing parity evidence.
- Public examples.
- Installation instructions.

Keep documentation concise and accurate.

Preserve historical research.

Mark superseded architectural decisions appropriately.

Do not create separate phase planning documents or repetitive
completion reports unless genuinely necessary.

------------------------------------------------------------
12. Phase completion report
------------------------------------------------------------

At the end of each phase provide a concise report:

### Phase [number] — [name]

Status: Complete / Blocked

- Existing functionality reused.
- Missing functionality implemented.
- Redundant functionality removed.
- Verification results.
- Remaining material limitations.
- Commit hash and push status.
- Next phase.

Do not repeat the entire master prompt or implementation history.

Report only information relevant to the completed phase.

------------------------------------------------------------
13. Authorization boundaries
------------------------------------------------------------

Authorized:

- Implementing the requested phase.
- Reusing and refactoring existing code.
- Removing unnecessary experimental API compatibility.
- Updating repository consumers.
- Running local verification.
- Creating disposable local development fixtures.
- Updating documentation.
- Committing verified changes directly to main.
- Pushing verified changes to origin/main.

Not authorized without separate approval:

- Publishing the package.
- Changing licensing.
- Making the repository public.
- Accessing production application data.
- Performing production migrations.
- Deploying to production.
- Destructive changes to existing application data.
- Major new resource strategies.
- Unapproved dependency policy changes.
- Final native-default activation before readiness approval.

------------------------------------------------------------
14. Session execution
------------------------------------------------------------

Execute only the phase explicitly requested.

If no phase is specified, start with Phase 1.

If a requested phase is already complete with valid evidence,
report that fact and identify the next incomplete phase.

Do not manufacture additional work.

Do not restart completed phases without a demonstrated reason.

Do not finish with only a plan.

Implement, integrate, verify, commit, push and stop.

Wait for my instruction before beginning the next phase.
