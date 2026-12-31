#!/usr/bin/env bash
set -euo pipefail

root=$(git rev-parse --show-toplevel)
cd "$root"
export RUSTUP_TOOLCHAIN=1.100.1

status=0

check() {
    local configuration=$1 target=$2 features
    shift 2
    printf '\nChecking %s\n' "$configuration"

    if features=$(cargo tree --locked "$@" --depth 0 --edges normal,build --format '{f}'); then
        if [[ ,$features, == *,sqlite,* ]]; then
            printf '%s: SQLite activated\n' "$configuration"
            if [[ $configuration == 'Native schema + Laravel '* ]]; then
                printf '%s: stero-tenancy sqlite must be inactive\n' "$configuration" >&2
                status=1
            fi
        else
            printf '%s: SQLite inactive\n' "$configuration"
        fi
    else
        printf '%s: failed to resolve features (SQLite status unknown)\n' "$configuration" >&2
        status=1
    fi

    if cargo check --locked "$target" "$@"; then
        printf 'Passed: %s\n' "$configuration"
    else
        printf 'Failed: %s\n' "$configuration" >&2
        status=1
    fi
}

check 'No defaults' --lib --no-default-features
check 'Default' --lib
check 'Native schema + Laravel SQLite' \
    --lib --no-default-features \
    --features native-schema,laravel/database-sqlite
check 'Native schema + Laravel PostgreSQL' \
    --lib --no-default-features \
    --features native-schema,laravel/database-postgres
check 'Native schema + Laravel MySQL' \
    --lib --no-default-features \
    --features native-schema,laravel/database-mysql
for feature in sqlite postgres mysql redis inertia; do
    check "$feature" --lib --no-default-features --features "$feature"
done
check installer --bin=stero-tenancy --no-default-features --features installer

exit "$status"
