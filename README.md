# Rust Tenancy Lab

A private research and experimentation workspace for the development of an original, Rust-native multi-tenancy package for Laravel Rust.

**Status:** Phase P0 — framework feasibility. This repository is not a production tenancy package. No feature-parity, security or runtime compatibility claims have been established by this lab yet.

The goal is functional parity with the identified public behavior of Stancl Tenancy v3 and v4, using idiomatic Rust design rather than a PHP-to-Rust port. Engineering decisions will be based on primary-source research, reproducible experiments and review by the project owner.

This repository will contain research, architecture decision records, disposable experiments, test evidence and the development roadmap. It must not contain production data, customer information, credentials or secrets.

Initial framework baseline: Laravel Rust 0.4.0. The final package name, license, publication and production migration schedule remain undecided.

## Start here

- [Current project status](docs/PROJECT_STATUS.md)
- [Consolidated technical research and feature parity matrix](docs/research/Rust_Tenancy_Technical_Research_Report.md)
- [P0 experiment plan](docs/P0_EXPERIMENT_PLAN.md)
- [Architecture decision record process](docs/adr/README.md)
- [Experiment workflow](experiments/README.md)
- [Engineering and collaboration rules](AGENTS.md)

The research report is a dated baseline, not an implementation status report. The current status and accepted ADRs record later findings. The owner reviews substantive changes through pull requests. Do not release or publish the laboratory as a package.
