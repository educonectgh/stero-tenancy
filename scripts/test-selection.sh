#!/usr/bin/env bash
set -euo pipefail
check() (
    source scripts/affected.sh
    expected=$1 excluded=$2
    shift 2
    affected <(printf '%s\0' "$@")
    selected=" ${targets[*]} ${!services[*]} "
    for name in $expected; do
        [[ $selected == *" $name "* ]] || { echo "Missing $name" >&2; exit 1; }
    done
    for name in $excluded; do
        [[ $selected != *" $name "* ]] || { echo "Unexpected $name" >&2; exit 1; }
    done
)
check '' '--lib --tests postgres mysql redis installer' README.md
check 'secrets provider' 'redis mysql' src/secrets.rs
check 'http_tenancy identification domains' 'postgres' src/http.rs
check 'database_isolation native_database_hooks' 'postgres mysql' src/database/sqlite.rs
check 'postgres' 'mysql redis' src/database/postgres.rs
check 'mysql mariadb' 'postgres' src/database/mysql.rs
check 'durable_admission bootstrap recovery' 'postgres redis' src/queue/sqlite.rs
check 'redis' 'mysql' src/resources/store.rs
check 'durable_admission bootstrap' 'postgres mysql' src/resources/cache.rs src/resources/session.rs src/resources/disk.rs
check 'installer' 'postgres mysql' installer/src/main.rs
check 'installer' 'postgres mysql' templates/tenancy.rs
check 'authority typed_identity lifecycle foundation database_isolation recovery' 'installer' src/scope.rs
check 'postgres mysql mariadb database_isolation' 'installer' src/database.rs
check 'postgres redis http_tenancy' 'mysql' src/http.rs src/resources/store.rs tests/postgres_tls.rs
check '--tests postgres mysql redis installer' 'full' Cargo.toml
