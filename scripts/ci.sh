#!/usr/bin/env bash
# Called by verify.sh from either a working tree or an exported Git tree.
set -Eeuo pipefail
mode=$1 cache=$2 input=$3
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-3}
export CARGO_TARGET_DIR="$PWD/target" TENANCY_CONTAINER_ENGINE=podman CARGO_TERM_COLOR=never
export TENANCY_INSTALLER_TARGET_DIR="$CARGO_TARGET_DIR/installer-fixtures"
unset TENANCY_SCAFFOLD TENANCY_POSTGRES_FLEET_CLI
stage=setup
trap 'echo "Failed during $stage: $BASH_COMMAND ($SECONDS seconds)" >&2' ERR
step() { stage=$*; echo "[$SECONDS s] $stage"; }
installer=(--features installer)
lint() { cargo clippy --locked --all-targets "$@" -- -D warnings; }

scaffold() {
    local archive=$cache/laravel.tar.gz
    mkdir -p "$cache"
    if [[ ! -f $archive ]]; then
        gh api repos/laravel/rust/tarball/v0.7.0 > "$tmp/scaffold.tar.gz"
        mv "$tmp/scaffold.tar.gz" "$archive"
    fi
    echo "3ebe5617fa7bf70ea8fbe937b2f325381fcc9b61a3639280d8765e80f50e7acc  $archive" | sha256sum -c
    export TENANCY_SCAFFOLD=$tmp/laravel
    mkdir "$TENANCY_SCAFFOLD"
    tar -xzf "$archive" --strip-components=1 -C "$TENANCY_SCAFFOLD"
}
app() {
    TENANCY_DRIVER=$1 TENANCY_PORT=$2 cargo test --locked "${installer[@]}" --test install laravel_scaffold -- --ignored
}
postgres() {
    start postgres:18.7 5432 POSTGRES_PASSWORD fixture-admin -p 127.0.0.1::5433
    ready podman exec "$id" pg_isready -h 127.0.0.1 -U postgres
    podman exec -i "$id" psql -Xq -v ON_ERROR_STOP=1 -U postgres < tests/support/postgres_lab.sql
}
postgres_standby_ready() {
    local tenant=$1
    PGCONNECT_TIMEOUT=2 PGSSLMODE=disable PGPASSWORD="fixture-replica-$tenant" \
        /usr/bin/psql -XAtw -v ON_ERROR_STOP=1 -h 127.0.0.1 \
        -p "$TENANCY_POSTGRES_STANDBY_PORT" -U "replica_$tenant" -d "replica_tenant_$tenant" \
        -c 'SELECT standby FROM routing WHERE id = 1' | grep -Fx t
}
pair() {
    postgres
    export TENANCY_POSTGRES_OTHER_PORT=$port
    postgres
    export TENANCY_POSTGRES_PORT=$port TENANCY_POSTGRES_CA=$tmp/ca-$id.crt
    local standby
    standby=$(podman port "$id" 5433/tcp)
    export TENANCY_POSTGRES_STANDBY_PORT=${standby##*:}
    podman exec -i --user postgres "$id" sh -s < tests/support/start_postgres_standby.sh
    sh tests/support/enable_postgres_tls.sh "$id" "$TENANCY_POSTGRES_CA"
    ready postgres_standby_ready a
    ready postgres_standby_ready b
}
pg_tests() {
    step PostgreSQL isolation, replication and TLS
    local tests=(--test postgres_isolation --test postgres_replica --test postgres_shared --test postgres_shared_schema --test postgres_tls)
    cargo clippy --locked --features postgres --lib "${tests[@]}" -- -D warnings
    cargo build --locked --features postgres --example postgres_fleet_fixture
    pair
    export TENANCY_POSTGRES_FLEET_CLI=$PWD/target/debug/examples/postgres_fleet_fixture
    cargo test --locked --features postgres "${tests[@]}"
    unset TENANCY_POSTGRES_FLEET_CLI
    postgres
    export TENANCY_POSTGRES_PORT=$port
    cargo test --locked --features postgres --test postgres_isolation --test configured_install --test configured_run -- --ignored
    if [[ -n ${TENANCY_SCAFFOLD:-} ]]; then
        step Fresh PostgreSQL application
        app postgres "$port"
        ln -s /usr/bin/psql "$tmp/psql"
        PATH="$tmp:$PATH" cargo test --locked "${installer[@]}" --test install freshly_scaffolded_postgres -- --ignored
    fi
    cleanup
    containers=()
}
mysql_tests() {
    for flavor in mysql mariadb; do
        if [[ $mode == standard && ! ${services[$flavor]:-} ]]; then continue; fi
        step "$flavor isolation and replication"
        sh tests/support/test_mysql_replica.sh "$flavor"
        if [[ $flavor == mysql ]]; then
            start mysql:9.7.4.1 3306 MYSQL_ROOT_PASSWORD fixture-admin
        else
            start mariadb:12.3.4 3306 MARIADB_ROOT_PASSWORD fixture-admin
        fi
        ready podman exec "$id" "$flavor" -h127.0.0.1 -uroot -pfixture-admin -e 'SELECT 1'
        TENANCY_MYSQL_PORT=$port TENANCY_MYSQL_FLAVOR=$flavor cargo test --locked --features mysql --test mysql_isolation -- --ignored
    done
    cleanup
    containers=()
}
redis_tests() {
    step Redis and workers
    cargo clippy --locked --features redis --lib --test durable_admission --test bootstrap -- -D warnings
    start redis:7.4.2 6379 TENANCY_FIXTURE
    ready podman exec "$id" redis-cli ping
    if [[ $mode == full ]]; then
        # The default suite already ran the SQLite and memory cases.
        TENANCY_REDIS_URL=redis://127.0.0.1:$port cargo test --locked --features redis --test durable_admission res_04_redis_selected_connection_and_scoped_script -- --ignored 2>&1 | tee "$tmp/redis"
    else
        TENANCY_REDIS_URL=redis://127.0.0.1:$port cargo test --locked --features redis --test durable_admission --test bootstrap -- --include-ignored
    fi
    cleanup
    containers=()
}
install_tests() {
    step Installer and SQLite application
    scaffold
    step Installer lint and tests
    cargo clippy --locked "${installer[@]}" --bin stero-tenancy --test install -- -D warnings
    cargo test --locked "${installer[@]}" --bin stero-tenancy --test install
    step Fresh SQLite application
    app sqlite 0
}
# Keep this independent of affected.sh so a broken mapping cannot skip its test.
check_selector() {
    local path
    while IFS= read -r -d '' path; do
        case "$path" in
            scripts/*|.husky/*|tests/support/*.sh|examples/deployment_lab.sh)
                step 'Checking verification rules'
                bash scripts/test-selection.sh "$@"
                break ;;
        esac
    done < "$input"
}

standard_services() {
    local engine pid status=0
    local -a workers=()
    # Give each worker a process group so cancellation reaches its commands.
    # Drain workers before the parent removes their temporary files.
    trap 'if ((${#workers[@]})); then kill -TERM -- "${workers[@]/#/-}" 2>/dev/null || :; wait; fi; exit 143' TERM INT
    set -m
    # Each child owns its containers. Keep the two MySQL flavors sequential
    # so they can share one Clippy pass and the same installer build artifacts.
    for engine in postgres mysql redis; do
        if [[ -z ${services[$engine]:-} ]]; then
            [[ $engine == mysql && ${services[mariadb]:-} ]] || continue
        fi
        (
            set +m
            trap cleanup EXIT
            trap 'exit 143' TERM
            export TENANCY_INSTALLER_TARGET_DIR="$TENANCY_INSTALLER_TARGET_DIR/$engine"
            start_time=$SECONDS
            case "$engine" in
                postgres) pg_tests ;;
                mysql)
                    step 'MySQL family lint'
                    cargo clippy --locked --features mysql --lib --test mysql_isolation --test mysql_replica -- -D warnings
                    mysql_tests ;;
                redis) redis_tests ;;
            esac
            step "$engine complete ($((SECONDS - start_time))s)"
        ) &
        workers+=("$!")
    done
    set +m
    # Always collect every status, including an early failure followed by success.
    for pid in "${workers[@]}"; do
        wait "$pid" || status=$?
    done
    trap 'exit 143' TERM
    trap - INT
    return "$status"
}

tenant_testing() {
    step 'Laravel tenancy test helpers'
    cargo clippy --locked --features testing --lib --test tenant_testing -- -D warnings
    cargo test --locked --features testing --test tenant_testing -- --skip workload::
}

standard() {
    check_selector "${1:-}"
    source scripts/affected.sh
    affected "$input" "${2:-}"
    if $package; then
        step 'Package creation'
        cargo package --locked --no-verify --allow-dirty
    fi
    if [[ ${services[testing]:-} ]]; then tenant_testing; fi
    if (( ${#targets[@]} )); then
        step 'Affected package lint'
        cargo clippy --locked "${targets[@]}" -- -D warnings
        step 'Affected package tests'
        cargo test --locked "${targets[@]}"
    fi
    if [[ ${services[installer]:-} ]]; then install_tests; fi
    standard_services
    step 'Standard complete'
}
source tests/support/containers.sh
tmp=$(mktemp -d)
export TMPDIR="$tmp"
trap 'cleanup; rm -rf -- "$tmp"' EXIT
trap 'exit 143' TERM
case "$mode" in
    standard) standard "${@:4}"; exit ;;
    full) ;;
    *) exit 2 ;;
esac

step Checking local prerequisites
# Generated fixture lockfiles resolve from the prepared local Cargo cache.
export CARGO_NET_OFFLINE=true
scaffold_images=(postgres:18.7 mysql:9.7.4.1 mariadb:12.3.4 redis:7.4.2)
fingerprint() {
    echo "$input"
    uname -a
    for version in 1.99.0 1.100.1; do
        rustc +"$version" -vV
        cargo +"$version" -V
    done
    cargo clippy -V
    rustfmt -V
    podman --version
    jq --version
    for image in "${scaffold_images[@]}"; do
        podman image inspect --format '{{.Id}}' "docker.io/library/$image"
    done
    sqlite3 --version
    /usr/bin/psql --version
    openssl version
    env | grep -E '^(RUST|CARGO|CC=|CFLAGS=|PATH=|LD_|LIBRARY_PATH=)' | grep -v '^CARGO_TARGET_DIR=' | sort
    for file in "${CARGO_HOME:-$HOME/.cargo}"/config{,.toml}; do
        if [[ -f $file ]]; then sha256sum "$file"; fi
    done
}
fingerprint | sha256sum > "$tmp/key"
if cmp -s "$tmp/key" "$cache/passed" && [[ -n $(find "$cache/passed" -mmin -1440) ]]; then
    step "Reusing successful Full for $input"
    exit
fi
rm -f "$cache/passed"
# Native verification owns its own database fixtures. Start it before
# the SQLite suite so the admission matrix gets the full run window.
(
    step Native registry, published migrations and all 16 dedicated database combinations
    bash tests/support/native_admission.sh
) &
native_pid=$!
step Formatting and toolchains
cargo fmt --all --check
step Rust 1.99.0 compatibility
cargo +1.99.0 check --locked --features installer --lib --bin stero-tenancy
tenant_testing
step Inertia
cargo test --locked --features inertia --test durable_admission feat_16_
step Strict Clippy and minimal features
lint
lint --no-default-features
lint --all-features
cargo test --locked --no-default-features
step Default features, recovery, queues and documentation
cargo test --locked 2>&1 | tee "$tmp/default"
step Executable examples
cargo run --locked --example tenant_report -- list | grep -F 'tenancy:run'
bash examples/deployment_lab.sh
redis_tests
step Checking required phase coverage
while read -r profile suite filter; do
    awk -v suite="$suite" -v filter="$filter" '
        /Running / { active = index($0, "tests/" suite ".rs ") }
        active && /^test / && index($0, filter) && / \.\.\. ok$/ { found=1 }
        END { exit !found }
    ' "$tmp/$profile" || { echo "Missing passing test: $suite $filter" >&2; exit 1; }
done < scripts/required-tests.txt
install_tests
# These engines use independent fixtures and distinct scaffold binaries.
# Let database startup and test execution overlap while Cargo serializes builds.
(
    trap cleanup EXIT
    trap 'exit 143' TERM
    export TENANCY_INSTALLER_TARGET_DIR="$TENANCY_INSTALLER_TARGET_DIR/postgres"
    pg_tests
) &
pg_pid=$!
(
    trap cleanup EXIT
    trap 'exit 143' TERM
    export TENANCY_INSTALLER_TARGET_DIR="$TENANCY_INSTALLER_TARGET_DIR/mysql"
    mysql_tests
) &
mysql_pid=$!
(
    trap cleanup EXIT
    trap 'exit 143' TERM
    step All features with fresh fixtures
    pair
    sh tests/support/test_mysql_replica.sh mysql full
) &
all_features_pid=$!
database_status=0
wait "$pg_pid" || database_status=$?
wait "$mysql_pid" || database_status=$?
wait "$native_pid" || database_status=$?
wait "$all_features_pid" || database_status=$?
((database_status == 0)) || exit "$database_status"
mv "$tmp/key" "$cache/passed"
step Complete
