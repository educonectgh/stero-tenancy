# Standard consumes NUL-delimited paths from the working tree or an outgoing diff.
# Keep service selection separate from the package test targets.
declare -A suites=() services=()
all=false
package=false
select_tests() { for suite in "$@"; do suites[$suite]=1; done; }
service() { for engine in "$@"; do services[$engine]=1; done; }
sqlite_tests() {
    select_tests database_isolation native_database_hooks persistent_registry native_registry durable_admission recovery
}
core_tests() {
    sqlite_tests
    select_tests authority typed_identity foundation lifecycle safety bootstrap provider automatic http_tenancy identification
}
affected() {
    local path impact engine classified=false
    if [[ -n ${2:-} ]] && impact=$(python3 scripts/cargo-impact.py "$2" "$PWD"); then
        for engine in $impact; do service "$engine"; done
        classified=true
    fi
    while IFS= read -r -d '' path; do
        case "$path" in
            Cargo.toml|Cargo.lock)
                package=true
                if ! $classified; then all=true; fi ;;
            src/lib.rs)
                if ! $classified; then all=true; fi ;;
            tests/support/enable_postgres_tls.sh|tests/support/start_postgres_standby.sh) service postgres ;;
            tests/support/test_mysql_replica.sh) service mysql mariadb ;;
            src/testing.rs|src/testing/*|tests/tenant_testing.rs|tests/tenant_testing/*|tests/fixtures/testing/*|scripts/benchmark-tenancy.sh)
                service testing ;;
            *.md|LICENSE*|.gitignore|.github/*|.husky/*|package*.json|scripts/*|tests/support/*.sh|examples/deployment_lab.sh)
                # Diff, shell and JSON checks are handled by verify.sh.
                ;;
            installer/*|templates/*) service installer ;;
            src/resources/store.rs|tests/durable_admission/phase4.rs) service redis ;;
            *postgres*|*shared_schema*) service postgres; select_tests configured_install configured_run ;;
            *mariadb*) service mariadb; select_tests configured_install configured_run ;;
            *mysql*) service mysql mariadb; select_tests configured_install configured_run ;;
            *queue*|*worker*|*delivery*) select_tests durable_admission bootstrap recovery ;;
            *redis*) service redis ;;
            *sqlite*) sqlite_tests ;;
            src/resources/*|src/resources.rs|tests/durable_admission/*)
                select_tests durable_admission bootstrap safety ;;
            src/http*|src/identification*|src/domains*)
                select_tests http_tenancy identification domains automatic authority bootstrap ;;
            src/database*|tests/support/*|tests/fixtures/*|src/persistent_registry/native*|tests/native_registry.rs|tests/configured_*.rs)
                sqlite_tests
                select_tests custom_provisioning phase5a configured_install configured_run
                service postgres mysql mariadb ;;
            src/secrets*) select_tests secrets configured_install configured_run provider ;;
            src/persistent_registry/domains.rs|src/persistent_registry/urls.rs|src/persistent_registry/impersonation.rs|src/persistent_registry/impersonation/*)
                core_tests
                select_tests domains ;;
            src/identity.rs|src/model.rs|src/authority.rs|src/scope.rs|src/lifecycle.rs|src/registry.rs|src/persistent_registry*|src/durable*|src/audit.rs)
                core_tests ;;
            src/provider*|examples/tenant_report*)
                select_tests provider configured_install configured_run bootstrap automatic phase5a
                service installer ;;
            tests/*.rs)
                name=${path#tests/}
                name=${name%%[./]*}
                if [[ -f tests/$name.rs ]]; then select_tests "$name"; else all=true; fi ;;
            *) all=true ;;
        esac
    done < "$1"
    if $all; then
        echo 'Broad changes. Run ./scripts/verify.sh full manually before a milestone.'
        service postgres mysql mariadb redis installer testing
    fi
    targets=()
    if $all; then
        targets=(--tests)
    elif (( ${#suites[@]} )); then
        targets=(--lib)
        for suite in "${!suites[@]}"; do targets+=(--test "$suite"); done
    fi
    echo "Standard: diff and syntax ${targets[*]} ${!services[*]}"
    if $package; then echo 'Standard: package creation'; fi
}
