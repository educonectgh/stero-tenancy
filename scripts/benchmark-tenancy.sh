#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
threads=${TENANCY_TEST_THREADS:-4}
echo "Rust $(rustc --version), $(uname -sm), $threads test threads"
if [[ -r /proc/cpuinfo ]]; then grep -m1 'model name' /proc/cpuinfo || :; fi
if [[ -r /sys/fs/cgroup/cpu.max ]]; then cat /sys/fs/cgroup/cpu.max; fi
runner=(cargo test --locked --features testing --test tenant_testing)
echo "Build (use an empty CARGO_TARGET_DIR for a cold measurement)"
time "${runner[@]}" --no-run
echo "Timed workload including setup and teardown"
log=$(mktemp)
trap 'rm -f "$log"' EXIT
time timeout 600 "${runner[@]}" -- --ignored --test-threads="$threads" --format=pretty workload:: | tee "$log"
grep -q 'test result: ok. 1000 passed; 0 failed;' "$log"
