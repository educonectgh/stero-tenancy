#!/usr/bin/env bash
set -euo pipefail
selector=$PWD/scripts/affected.sh
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"' EXIT

# Full reads a final newline and requires an actual passing test for each row.
manifest=scripts/required-tests.txt
[[ -s $manifest && $(tail -c 1 "$manifest" | wc -l) == 1 ]] || {
    echo "Missing, empty or unterminated $manifest" >&2
    exit 1
}
awk '!/^(default|redis) [a-zA-Z0-9_]+ [a-zA-Z0-9_]+$/ || seen[$0]++ {
    print "Invalid or duplicate required test: " $0
    exit 1
}' "$manifest"
if [[ -n ${1:-} ]]; then
    awk 'NR == FNR { present[$0]=1; next }
        !($0 in present) { print "Required test removed: " $0; failed=1 }
        END { exit failed }' "$manifest" "$1"
fi

# Keep root-existence and deletion cases independent of the developer's tree.
cd "$fixture"
mkdir tests
touch tests/authority.rs tests/domains.rs
check() (
    local expected=$1 engines=$2
    shift 2
    # shellcheck source=scripts/affected.sh
    source "$selector"
    : > paths
    if (($#)); then printf '%s\0' "$@" > paths; fi
    affected paths > plan
    trap 'echo "Wrong selection for: $*" >&2; cat plan >&2' ERR

    # Check the actual Cargo argument pairs. Consume each expected name once,
    # so extra, missing and duplicate tests fail regardless of hash iteration order.
    local -a names keys
    read -ra names <<< "$expected"
    read -ra keys <<< "$engines"
    [[ ${#services[@]} == "${#keys[@]}" ]]
    for key in "${keys[@]}"; do [[ ${services[$key]:-} == 1 ]]; done
    if [[ $expected == --tests ]]; then
        [[ $all == true && ${#targets[@]} == 1 && ${targets[0]} == --tests ]]
        exit
    fi
    [[ $all == false && ${#suites[@]} == "${#names[@]}" ]]
    if [[ -z $expected ]]; then
        [[ ${#targets[@]} == 0 ]]
        exit
    fi
    [[ ${targets[0]} == --lib && ${#targets[@]} == $((1 + 2 * ${#names[@]})) ]]
    for name in "${names[@]}"; do [[ ${suites[$name]:-} == 1 ]]; done
    for ((i=1; i<${#targets[@]}; i+=2)); do
        name=${targets[i+1]}
        [[ ${targets[i]} == --test && ${suites[$name]:-} == 1 ]]
        unset 'suites[$name]'
    done
)

sqlite='database_isolation native_database_hooks persistent_registry native_registry durable_admission recovery'
core="$sqlite authority typed_identity foundation lifecycle safety bootstrap provider automatic http_tenancy identification"
http='http_tenancy identification domains automatic authority bootstrap'
configured='configured_install configured_run'
queue='durable_admission bootstrap recovery'
everything='postgres mysql mariadb redis installer testing'

check '' ''
for path in src/testing.rs src/testing/refresh.rs testing-macros/src/lib.rs testing-macros/Cargo.toml \
    tests/tenant_testing.rs tests/tenant_testing/reuse.rs tests/fixtures/testing/tenant/0001_users.rs scripts/benchmark-tenancy.sh; do
    check '' testing "$path"
done
for path in README.md .github/workflows/postgres.yml .husky/pre-push package.json \
    scripts/{affected,ci,verify,test-selection,test-hooks}.sh scripts/required-tests.txt \
    tests/support/{containers,native_admission,server_runtime}.sh examples/deployment_lab.sh; do
    check '' '' "$path"
done
check '' '' $'docs/a b\nmysql.md'
for path in src/{authority,scope,identity,model,lifecycle,audit,durable/execution}.rs; do
    check "$core" '' "$path"
done
for path in src/persistent_registry/{domains,urls,impersonation,impersonation/http}.rs; do
    check "$core domains" '' "$path"
done
check "secrets provider $configured" '' src/secrets.rs
check "secrets provider $configured" '' scripts/verify.sh src/secrets.rs src/secrets.rs
check "$http" '' src/http.rs
check "$http" '' src/identification/mod.rs
for path in src/resources/{access,cache,cache/native,session,tokens,disk}.rs; do
    check 'durable_admission bootstrap safety' '' "$path"
done
for path in src/queue/sqlite.rs src/resources/delivery.rs tests/durable_admission/worker_boundary.rs; do
    check "$queue" '' "$path"
done
check "$queue" '' src/queue.rs archived.md
check '' redis src/resources/store.rs
check '' redis tests/durable_admission/phase4.rs
check "$sqlite" '' src/database/sqlite.rs
check "$sqlite" '' src/persistent_registry/sqlite.rs
for path in src/database.rs src/persistent_registry/native/protection.rs tests/native_registry.rs; do
    check "$sqlite custom_provisioning phase5a $configured" 'postgres mysql mariadb' "$path"
done
check "$configured" postgres src/database/postgres.rs
check "$configured" postgres src/database/shared_schema.rs
check "$configured" 'mysql mariadb' src/database/mysql.rs
check "$configured" mariadb src/database/mariadb.rs
check '' postgres tests/support/enable_postgres_tls.sh
check '' postgres tests/support/start_postgres_standby.sh
check '' 'mysql mariadb' tests/support/test_mysql_replica.sh
check '' installer installer/src/main.rs
check '' installer templates/tenancy.rs
check "provider $configured bootstrap automatic phase5a" installer src/provider.rs
check authority '' tests/authority.rs
check domains '' tests/domains/sync.rs
check "$http $configured" 'postgres redis' src/http.rs src/resources/store.rs tests/postgres_tls.rs
check "$http $configured" 'redis postgres' tests/postgres_tls.rs src/resources/store.rs src/http.rs
for path in Cargo.toml Cargo.lock src/unmapped.rs tests/deleted.rs; do
    check --tests "$everything" "$path"
done
check --tests "$everything" src/secrets.rs Cargo.toml
echo 'Selector checks passed'
