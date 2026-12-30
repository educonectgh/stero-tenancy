#!/usr/bin/env bash
# Fresh private databases only. Never use an existing service or download images.
set -euo pipefail
export CARGO_NET_OFFLINE=true
containers=()
cleanup() {
    for container in "${containers[@]}"; do
        podman rm -fv "$container" >/dev/null || true
    done
}
trap cleanup EXIT
start() {
    id=$(podman run --pull=never -d -p "127.0.0.1::$2" -e "$3=lab_root" "docker.io/library/$1")
    containers+=("$id")
    port=$(podman port "$id" "$2/tcp")
    port=${port##*:}
}
ready() {
    for _ in {1..90}; do
        if "$@" >/dev/null 2>&1; then return; fi
        sleep 1
    done
    echo "Disposable database did not start" >&2
    exit 1
}
start redis:7.4.2 6379 TENANCY_FIXTURE
export TENANCY_REDIS_URL="redis://127.0.0.1:$port"
ready podman exec "$id" redis-cli ping
start postgres:18.7 5432 POSTGRES_PASSWORD
pg=$id
export TENANCY_NATIVE_POSTGRES_PORT=$port
start mysql:9.7.4.1 3306 MYSQL_ROOT_PASSWORD
mysql=$id
export TENANCY_TENANT_MYSQL_PORT=$port
start mariadb:12.3.4 3306 MARIADB_ROOT_PASSWORD
maria=$id
export TENANCY_TENANT_MARIA_PORT=$port
export TENANCY_NATIVE_TEST_PASSWORD=lab_owner TENANCY_NATIVE_WRITER_PASSWORD=lab_writer
export TENANCY_TENANT_TEST_PASSWORD=lab_runtime
export TENANCY_PROVISION_TEST_PASSWORD=lab_root
psql_lab() {
    podman exec -i "$pg" psql -v ON_ERROR_STOP=1 -U postgres "$@"
}
ready podman exec "$pg" pg_isready -h 127.0.0.1 -U postgres
psql_lab < tests/support/postgres_lab.sql
psql_lab <<'SQL'
CREATE ROLE tenancy_native LOGIN PASSWORD 'lab_owner';
CREATE ROLE tenancy_writer LOGIN PASSWORD 'lab_writer';
CREATE ROLE pool_runtime LOGIN PASSWORD 'lab_runtime';
CREATE DATABASE tenancy_native_admission OWNER tenancy_native;
REVOKE ALL ON DATABASE tenancy_native_admission FROM PUBLIC;
GRANT CONNECT ON DATABASE tenancy_native_admission TO tenancy_writer;
SQL
for name in first second; do
    psql_lab <<SQL
CREATE ROLE runtime_$name LOGIN PASSWORD 'lab_runtime';
CREATE DATABASE lab_$name;
REVOKE ALL ON DATABASE lab_$name FROM PUBLIC;
GRANT CONNECT ON DATABASE lab_$name TO runtime_$name;
\connect lab_$name
CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL);
INSERT INTO records VALUES (1,'$name');
GRANT SELECT, UPDATE ON records TO runtime_$name;
SQL
done
for engine in mysql maria; do
    client=mysql
    if [[ $engine == maria ]]; then client=mariadb; fi
    sql=(podman exec -i "${!engine}" "$client" -h 127.0.0.1 -uroot -plab_root)
    ready "${sql[@]}" -e 'SELECT 1'
    "${sql[@]}" <<'SQL'
CREATE USER 'tenancy_native'@'%' IDENTIFIED BY 'lab_owner';
CREATE USER 'tenancy_writer'@'%' IDENTIFIED BY 'lab_writer';
CREATE USER 'pool_runtime'@'%' IDENTIFIED BY 'lab_runtime';
CREATE DATABASE tenancy_native_admission;
GRANT ALL ON tenancy_native_admission.* TO 'tenancy_native'@'%' WITH GRANT OPTION;
SQL
    for name in first second; do
        "${sql[@]}" <<SQL
CREATE DATABASE lab_$name;
CREATE USER 'runtime_$name'@'%' IDENTIFIED BY 'lab_runtime';
CREATE TABLE lab_$name.records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL);
INSERT INTO lab_$name.records VALUES (1,'$name');
GRANT SELECT, UPDATE ON lab_$name.records TO 'runtime_$name'@'%';
SQL
    done
done
for suffix in registry registry_legacy leases fleet receipts import published; do
    psql_lab <<SQL
CREATE DATABASE tenancy_native_$suffix OWNER tenancy_native;
REVOKE ALL ON DATABASE tenancy_native_$suffix FROM PUBLIC;
GRANT CONNECT ON DATABASE tenancy_native_$suffix TO tenancy_writer;
SQL
    for engine in mysql maria; do
        client=mysql
        if [[ $engine == maria ]]; then client=mariadb; fi
        podman exec -i "${!engine}" "$client" -uroot -plab_root <<SQL
CREATE DATABASE tenancy_native_$suffix;
GRANT ALL ON tenancy_native_$suffix.* TO 'tenancy_native'@'%' WITH GRANT OPTION;
SQL
    done
done
for central in postgres mysql mariadb; do
    export TENANCY_NATIVE_MYSQL_PORT=$TENANCY_TENANT_MYSQL_PORT
    if [[ $central == mariadb ]]; then export TENANCY_NATIVE_MYSQL_PORT=$TENANCY_TENANT_MARIA_PORT; fi
    cargo test --locked --all-features --test native_registry "native_${central}_" -- --ignored
    cargo test --locked --all-features --lib "native_${central}_" -- --ignored --skip admission
    cargo test --locked --manifest-path installer/Cargo.toml --test install "published_${central}_v4" -- --ignored
done
for tenant in sqlite postgres mysql mariadb; do
  export TENANCY_TEST_TENANT_DRIVER=$tenant
  for central in sqlite postgres mysql mariadb; do
    if [[ $tenant == postgres ]]; then
        psql_lab tenancy_shared -c 'DROP POLICY IF EXISTS tenancy_admission ON shared_records' \
            -c 'DROP POLICY IF EXISTS tenancy_boundary ON shared_records'
        psql_lab lab_first -c "UPDATE records SET marker='first'"
    elif [[ $tenant == mysql ]]; then
        podman exec "$mysql" mysql -uroot -plab_root -e "UPDATE lab_first.records SET marker='first'"
    elif [[ $tenant == mariadb ]]; then
        podman exec "$maria" mariadb -uroot -plab_root -e "UPDATE lab_first.records SET marker='first'"
    fi
    args=()
    if [[ $central != sqlite ]]; then args=(-- --ignored); fi
    export TENANCY_NATIVE_MYSQL_PORT=$TENANCY_TENANT_MYSQL_PORT
    if [[ $central == mariadb ]]; then export TENANCY_NATIVE_MYSQL_PORT=$TENANCY_TENANT_MARIA_PORT; fi
    echo "Central $central with dedicated $tenant"
    result=$(cargo test --offline --locked --all-features --lib "native_${central}_admission" "${args[@]}") || { echo "$result"; exit 1; }
    echo "$result"
    grep -q '^test result: ok. 1 passed; 0 failed; 0 ignored;' <<<"$result"
    if [[ $tenant != mariadb && $central != sqlite ]]; then
        if [[ $central == postgres ]]; then
            psql_lab -c 'DROP DATABASE tenancy_native_admission' \
                -c 'CREATE DATABASE tenancy_native_admission OWNER tenancy_native' \
                -c 'REVOKE ALL ON DATABASE tenancy_native_admission FROM PUBLIC' \
                -c 'GRANT CONNECT ON DATABASE tenancy_native_admission TO tenancy_writer'
        elif [[ $central == mysql ]]; then
            podman exec "$mysql" mysql -uroot -plab_root -e 'DROP DATABASE tenancy_native_admission; CREATE DATABASE tenancy_native_admission'
        else
            podman exec "$maria" mariadb -uroot -plab_root -e 'DROP DATABASE tenancy_native_admission; CREATE DATABASE tenancy_native_admission'
        fi
    fi
  done
done
