#!/usr/bin/env bash
set -euo pipefail

root=$(git rev-parse --show-toplevel)
cd "$root"
export RUSTUP_TOOLCHAIN=1.100.1

status=0

check_driver() {
    local configuration=$1 driver=$2 actual=$3 expected=$4

    case "$expected:$actual" in
        yes:no)
            printf '%s: required %s driver is missing\n' "$configuration" "$driver" >&2
            status=1
            ;;
        no:yes)
            printf '%s: forbidden %s driver is present\n' "$configuration" "$driver" >&2
            status=1
            ;;
    esac
}

check() {
    local configuration=$1 target=$2 features dependencies
    local sqlite=no postgres=no mysql=no
    local expected_sqlite=no expected_postgres=no expected_mysql=no
    shift 2
    printf '\nChecking %s\n' "$configuration"

    if features=$(cargo tree --locked "$@" --depth 0 --edges normal,build --format '{f}'); then
        if [[ ,$features, == *,sqlite,* ]]; then
            printf '%s: stero-tenancy sqlite feature activated\n' "$configuration"
            if [[ $configuration == 'Native schema + Laravel '* ||
                  $configuration == persistence-deps ||
                  $configuration == inertia ||
                  $configuration == redis ]]; then
                printf '%s: stero-tenancy sqlite must be inactive\n' "$configuration" >&2
                status=1
            fi
        else
            printf '%s: stero-tenancy sqlite feature inactive\n' "$configuration"
        fi
    else
        printf '%s: failed to resolve root features\n' "$configuration" >&2
        status=1
    fi

    if dependencies=$(cargo tree --locked "$@" --edges normal,build --prefix none --format '{p}'); then
        if [[ $dependencies =~ (^|$'\n')(rusqlite|libsqlite3-sys)[[:space:]] ]]; then
            sqlite=yes
        fi
        if [[ $dependencies =~ (^|$'\n')tokio-postgres[[:space:]] ]]; then
            postgres=yes
        fi
        if [[ $dependencies =~ (^|$'\n')mysql_async[[:space:]] ]]; then
            mysql=yes
        fi

        case "$configuration" in
            'Default'|'Native schema + Laravel SQLite'|sqlite) expected_sqlite=yes ;;
            'Native schema + Laravel PostgreSQL'|postgres) expected_postgres=yes ;;
            'Native schema + Laravel MySQL'|mysql) expected_mysql=yes ;;
        esac
        # Standalone postgres and mysql temporarily allow SQLite.
        case "$configuration" in
            postgres|mysql) expected_sqlite=optional ;;
        esac

        printf '%s: SQLite=%s PostgreSQL=%s MySQL=%s\n' "$configuration" "$sqlite" "$postgres" "$mysql"
        check_driver "$configuration" SQLite "$sqlite" "$expected_sqlite"
        check_driver "$configuration" PostgreSQL "$postgres" "$expected_postgres"
        check_driver "$configuration" MySQL "$mysql" "$expected_mysql"
    else
        printf '%s: failed to resolve dependencies (SQLite=unknown PostgreSQL=unknown MySQL=unknown)\n' "$configuration" >&2
        status=1
    fi

    if cargo check --locked "$target" "$@"; then
        printf 'Compilation passed: %s\n' "$configuration"
    else
        printf 'Compilation failed: %s\n' "$configuration" >&2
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
check persistence-deps --lib --no-default-features --features persistence-deps
for feature in sqlite postgres mysql redis inertia; do
    check "$feature" --lib --no-default-features --features "$feature"
done
check installer --bin=stero-tenancy --no-default-features --features installer

exit "$status"
