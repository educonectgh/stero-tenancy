# P0-E00 — published framework build

This disposable crate validates compilation, linking and execution of a narrow public-facade smoke test for the published Laravel Rust 0.4.0 release. It does **not** validate provider hooks, an actual database connection, authorization or tenant isolation; those are later experiments.

## Baseline

- Rust 1.99.1, an exact patch of the manifest's declared 1.99 minimum minor.
- Laravel Rust `=0.4.0` from crates.io; dependency renamed to `laravel` to match the public library name.
- Default features disabled; only documented `database-sqlite` enabled as preparation for the structural fixtures.
- CI uses a single Ubuntu 24.04 job, read-only contents permission and pinned action commits. No server, secrets, extra dependencies, publishing step or automated write-back.

## Run locally or on CI

From this directory, with Rustup and build tools installed:

```sh
rustup toolchain install 1.99.1 --profile minimal
rustc +1.99.1 -Vv
cargo +1.99.1 -V
# On first resolution only, if no Cargo.lock has been committed:
cargo +1.99.1 generate-lockfile
sha256sum Cargo.lock
cargo +1.99.1 tree --locked --depth 1
cargo +1.99.1 test --locked
```

On the first CI run, preserve the actual generated Cargo.lock as an artifact, inspect its dependency versions and checksum, and commit it on the experiment branch. Repeat the workflow against the committed lockfile to complete the reproducibility gate. Never regenerate an established lockfile just to make a failed build pass.

Record runtime evidence in [E00 experiment record](../records/E00.md). A successful first resolution alone is not the full E00 pass.

## Primary source anchors

- [Laravel Rust 0.4.0 pinned manifest](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/Cargo.toml)
- [Public framework exports](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/lib.rs)
- [Application builder](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/foundation/mod.rs)
- [Database facade exports](https://github.com/laravel/rust-framework/blob/4271251a0a4839c8698088f9e2f2137289a86450/src/db/mod.rs)
- [Rust 1.99.1 release](https://blog.rust-lang.org/2026/10/15/Rust-1.99.1/)
