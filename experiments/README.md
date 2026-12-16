# Experiments

Experiments are optional, small investigations used when a real technical uncertainty cannot be resolved through source inspection or tests of the actual package. They are separate from production source in src/.

The initial [E00 build experiment in PR #2](https://github.com/educonectgh/rust-tenancy-lab/pull/2) demonstrated a successful first build and public-facade smoke test with the pinned Laravel Rust release on GitHub Actions. See the [CI run](https://github.com/educonectgh/rust-tenancy-lab/actions/runs/49876715550). A committed-lockfile repeat was not completed, and the experiment does not prove tenant security or feature parity. Its branch remains separate; no experimental Rust code is introduced by the documentation skeleton.

Only add a spike when it materially informs package development. Capture a concrete question, minimal synthetic fixture, actual observed outcome, limitations and relevant source references. If it is useful, record the result in [records/](records/README.md). Do not build a parallel package or duplicate the framework's existing tests.

The preferred path is to implement real package functionality in src/ and test it in tests/.
