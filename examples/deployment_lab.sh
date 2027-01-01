#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
engine=${TENANCY_CONTAINER_ENGINE:-docker}
scratch=$(mktemp -d)
postgres=tenancy-deploy-${scratch##*.}-postgres
redis=tenancy-deploy-${scratch##*.}-redis

cleanup() {
    "$engine" rm -f "$postgres" "$redis" >/dev/null 2>&1 || true
    rm -f "$scratch/output"
    rmdir "$scratch"
}
trap cleanup EXIT
trap 'exit 143' TERM

probe() {
    cargo run --locked --quiet --features postgres,redis --example deployment_lab
}

expect_failure() {
    expected=$1
    shift
    if "$@" >"$scratch/output" 2>&1; then
        echo 'Deployment probe accepted invalid configuration.' >&2
        exit 1
    fi
    if ! grep -q "^Deployment $expected" "$scratch/output" ||
        grep -q '^Deployment ready' "$scratch/output"; then
        cat "$scratch/output" >&2
        exit 1
    fi
}

missing_postgres() (unset TENANCY_POSTGRES_PORT; probe)
missing_redis() (unset TENANCY_REDIS_PORT; probe)
invalid_postgres() (export TENANCY_POSTGRES_PORT=not-a-port; probe)
invalid_redis() (export TENANCY_REDIS_PORT=0; probe)

export TENANCY_POSTGRES_PORT=1 TENANCY_REDIS_PORT=1
expect_failure 'configuration rejected:' missing_postgres
expect_failure 'configuration rejected:' missing_redis
expect_failure 'configuration rejected:' invalid_postgres
expect_failure 'configuration rejected:' invalid_redis
echo 'Missing and invalid ports rejected.'

"$engine" run -d --pull=never --name "$postgres" -p 127.0.0.1::5432 \
    -e POSTGRES_PASSWORD=fixture-admin docker.io/library/postgres:18.7 >/dev/null
"$engine" run -d --pull=never --name "$redis" -p 127.0.0.1::6379 \
    docker.io/library/redis:7.4.2 >/dev/null

await_ready() {
    attempts=0
    until "$@" >/dev/null 2>&1; do
        attempts=$((attempts + 1))
        if [ "$attempts" -ge 60 ]; then
            echo 'Disposable service did not become ready.' >&2
            exit 1
        fi
        sleep 1
    done
}

await_ready "$engine" exec "$postgres" pg_isready -h 127.0.0.1 -U postgres
await_ready "$engine" exec "$redis" redis-cli ping
"$engine" exec -i "$postgres" psql -Xq -v ON_ERROR_STOP=1 -U postgres -d postgres < tests/support/postgres_lab.sql >/dev/null
TENANCY_POSTGRES_PORT=$("$engine" port "$postgres" 5432/tcp | cut -d: -f2)
TENANCY_REDIS_PORT=$("$engine" port "$redis" 6379/tcp | cut -d: -f2)
probe

"$engine" stop "$redis" >/dev/null
expect_failure 'readiness failed:' probe
echo 'Unavailable Redis rejected.'
"$engine" start "$redis" >/dev/null
await_ready "$engine" exec "$redis" redis-cli ping
TENANCY_REDIS_PORT=$("$engine" port "$redis" 6379/tcp | cut -d: -f2)
probe
"$engine" stop "$postgres" >/dev/null
expect_failure 'readiness failed:' probe
echo 'Unavailable PostgreSQL rejected.'
