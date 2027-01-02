#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
threads=${TENANCY_TEST_THREADS:-4}
export TENANCY_BENCH_MODE=${TENANCY_BENCH_MODE:-pooled}
case "$TENANCY_BENCH_MODE" in
    fresh|pooled) echo "Database mode $TENANCY_BENCH_MODE" ;;
    *) echo "Choose fresh or pooled" >&2; exit 1 ;;
esac
[[ $threads =~ ^[1-9][0-9]*$ ]] || exit 1
echo "Rust $(rustc --version), $(uname -sm), $threads test threads"
if [[ -r /proc/cpuinfo ]]; then grep -m1 'model name' /proc/cpuinfo || :; fi
if [[ -r /sys/fs/cgroup/cpu.max ]]; then cat /sys/fs/cgroup/cpu.max; fi
runner=(cargo test --locked --features testing --test tenant_testing)
echo "Build (use an empty CARGO_TARGET_DIR for a cold measurement)"
time "${runner[@]}" --no-run
echo "Timed workload including setup and teardown"
log=$(mktemp)
trap 'rm -f "$log"' EXIT
time timeout 600 "${runner[@]}" -- --ignored --test-threads="$threads" --format=pretty --show-output workload:: | tee "$log"
grep -q 'test result: ok. 1000 passed; 0 failed;' "$log"
central=$(grep -c '^Built central test schema$' "$log")
tenant=$(grep -c '^Built tenant test schema$' "$log")
echo "Schema builds across 3,200 database uses — $central central and $tenant tenant"
if [[ $TENANCY_BENCH_MODE == fresh ]]; then
    (( central == 1100 && tenant == 2100 ))
elif (( threads <= 32 && (central >= 1100 || tenant >= 2100) )); then
    echo "Expected repeated leases to reuse prepared schemas" >&2
    exit 1
fi
