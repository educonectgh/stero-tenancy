#!/usr/bin/env bash
# Called by verify.sh from either a working tree or an exported Git tree.
set -Eeuo pipefail
mode=$1 cache=$2 input=$3
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
export CARGO_TARGET_DIR="$PWD/target" TENANCY_CONTAINER_ENGINE=podman CARGO_TERM_COLOR=never
mkdir -p "$cache/tmp"
export TMPDIR="$cache/tmp"
unset TENANCY_SCAFFOLD TENANCY_POSTGRES_FLEET_CLI
stage=setup
trap 'echo "Failed during $stage: $BASH_COMMAND ($SECONDS seconds)" >&2' ERR
step() { stage=$*; echo "[$SECONDS s] $stage"; }
installer=(--manifest-path installer/Cargo.toml)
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
pair() {
    postgres
    export TENANCY_POSTGRES_OTHER_PORT=$port
    postgres
    export TENANCY_POSTGRES_PORT=$port TENANCY_POSTGRES_CA=$tmp/ca.crt
    local standby
    standby=$(podman port "$id" 5433/tcp)
    export TENANCY_POSTGRES_STANDBY_PORT=${standby##*:}
    podman exec -i --user postgres "$id" sh -s < tests/support/start_postgres_standby.sh
    sh tests/support/enable_postgres_tls.sh "$id" "$TENANCY_POSTGRES_CA"
}
pg_tests() {
    step PostgreSQL isolation, replication and TLS
    lint --features postgres
    cargo build --locked --features postgres --example postgres_fleet_fixture
    pair
    export TENANCY_POSTGRES_FLEET_CLI=$PWD/target/debug/examples/postgres_fleet_fixture
    cargo test --locked --features postgres --test postgres_isolation --test postgres_shared --test postgres_shared_schema --test postgres_replica --test postgres_tls
    unset TENANCY_POSTGRES_FLEET_CLI
    postgres
    export TENANCY_POSTGRES_PORT=$port
    cargo test --locked --features postgres --test postgres_isolation --test configured_install --test configured_run -- --ignored
    if [[ -n ${TENANCY_SCAFFOLD:-} ]]; then
        app postgres "$port"
        ln -s /usr/bin/psql "$tmp/psql"
        PATH="$tmp:$PATH" cargo test --locked "${installer[@]}" --test install freshly_scaffolded_postgres -- --ignored
    fi
    cleanup
    containers=()
}
mysql_tests() {
    for flavor in mysql mariadb; do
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
    lint --features redis
    start redis:7.4.2 6379 TENANCY_FIXTURE
    ready podman exec "$id" redis-cli ping
    TENANCY_REDIS_URL=redis://127.0.0.1:$port cargo test --locked --features redis --test durable_admission --test bootstrap -- --include-ignored 2>&1 | tee "$tmp/redis"
    cleanup
    containers=()
}
install_tests() {
    step Installer and SQLite application
    scaffold
    lint "${installer[@]}"
    cargo test --locked "${installer[@]}"
    app sqlite 0
}
standard() {
    local pg=false mysql=false redis=false install=false native=false rust=false
    local -a tests=()
    while IFS= read -r -d '' path; do
        case "$path" in
            *.md|.husky/*|package*.json|scripts/*|.gitignore|.github/*|tests/support/*.sh) continue ;;
            installer/*) install=true; pg=true; mysql=true; continue ;;
            *postgres*) pg=true ;;
            *mysql*|*maria*) mysql=true ;;
            *redis*|*queue*|*worker*) redis=true ;;
            *sqlite*) tests+=(--test database_isolation --test native_database_hooks --test durable_admission) ;;
            tests/*.rs) suite=${path#tests/}; suite=${suite%%[./]*}
                if [[ -f tests/$suite.rs ]]; then tests+=(--test "$suite"); else pg=true; mysql=true; native=true; fi ;;
            *) pg=true; mysql=true; redis=true; native=true; install=true ;;
        esac
        rust=true
    done < "$input"
    if $rust; then
        step Compilation, lint and integration
        lint
        if (( ${#tests[@]} )); then tests+=(--lib); fi
        cargo test --locked "${tests[@]}"
    fi
    if $install; then install_tests; fi
    if $pg; then pg_tests; fi
    if $mysql; then mysql_tests; fi
    if $redis; then redis_tests; fi
    if $native; then bash tests/support/native_admission.sh; fi
}
source tests/support/containers.sh
tmp=$(mktemp -d)
trap 'cleanup; rm -rf -- "$tmp"' EXIT
if [[ $mode == standard ]]; then standard; exit; fi

step Checking local prerequisites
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
    for image in "${scaffold_images[@]}"; do
        podman image inspect --format '{{.Id}}' "docker.io/library/$image"
    done
    sqlite3 --version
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
step Formatting and toolchains
cargo fmt --all --check
cargo fmt "${installer[@]}" --check
for toolchain in 1.99.0 1.100.1; do
    step "Rust $toolchain SQLite and Inertia"
    cargo +"$toolchain" test --locked --no-default-features --features sqlite,native-schema
    cargo +"$toolchain" test --locked --features inertia --test durable_admission feat_16_
done
step Strict Clippy and minimal features
lint
lint --no-default-features
lint --all-features
cargo test --locked --no-default-features
step Default features, recovery, queues and documentation
cargo test --locked 2>&1 | tee "$tmp/default"
step Executable examples
export SCHOOL_A_DB=$tmp/a.sqlite SCHOOL_B_DB=$tmp/b.sqlite
sqlite3 "$SCHOOL_A_DB" "CREATE TABLE records(id INTEGER PRIMARY KEY, marker TEXT); INSERT INTO records VALUES(1, 'alpha');"
sqlite3 "$SCHOOL_B_DB" "CREATE TABLE records(id INTEGER PRIMARY KEY, marker TEXT); INSERT INTO records VALUES(1, 'beta');"
cargo run --locked --example tenant_report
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
pg_tests
mysql_tests
step All features with fresh fixtures
pair
sh tests/support/test_mysql_replica.sh mysql full
cleanup
containers=()
step Native registry, published migrations and all 16 dedicated database combinations
bash tests/support/native_admission.sh
mv "$tmp/key" "$cache/passed"
step Complete
