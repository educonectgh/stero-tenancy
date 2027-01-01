#!/usr/bin/env bash
# One fresh loopback service. No host database URLs, existing services or image pulls.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
source tests/support/containers.sh
export RUSTUP_TOOLCHAIN=1.100.1 CARGO_NET_OFFLINE=true

engine=${1:-}
case "$engine" in
    postgres) feature=postgres; required=tokio-postgres; forbidden=mysql_async ;;
    mysql|mariadb) feature=mysql; required=mysql_async; forbidden=tokio-postgres ;;
    *) echo "Usage: bash tests/support/server_runtime.sh postgres|mysql|mariadb" >&2; exit 2 ;;
esac
args=(--locked --no-default-features --features "$feature")
graph=$(cargo tree "${args[@]}" --edges normal,build,dev --prefix none --format '{p}')
root=$(cargo tree "${args[@]}" --edges normal --depth 0 --format '{f}')
if [[ ,$root, == *,sqlite,* ]] || ! grep -Eq "^$required " <<<"$graph" ||
   grep -Eq "^(rusqlite|libsqlite3-sys|$forbidden) " <<<"$graph"; then
    echo "Unexpected database dependencies for $engine ($root)" >&2
    exit 1
fi
export TENANCY_TEST_TENANT_DRIVER="$engine"
export TENANCY_NATIVE_TEST_PASSWORD=lab_owner TENANCY_NATIVE_WRITER_PASSWORD=lab_writer
export TENANCY_TENANT_TEST_PASSWORD=lab_runtime TENANCY_PROVISION_TEST_PASSWORD=lab_root
unset TENANCY_TEST_NATIVE_APPLICATION TENANCY_TEST_EXIT_DURING_NATIVE_WRITE \
    TENANCY_TEST_NATIVE_RECOVERY_WORKER TENANCY_TEST_JOURNAL

if [[ $engine == postgres ]]; then
    start postgres:18.7 5432 POSTGRES_PASSWORD
    export TENANCY_NATIVE_POSTGRES_PORT=$port
    ready podman exec "$id" pg_isready -h 127.0.0.1 -U postgres
    sql=(podman exec -i "$id" psql -Xq -v ON_ERROR_STOP=1 -U postgres)
    "${sql[@]}" < tests/support/postgres_lab.sql
    "${sql[@]}" <<'SQL'
CREATE ROLE tenancy_native LOGIN PASSWORD 'lab_owner';
CREATE ROLE tenancy_writer LOGIN PASSWORD 'lab_writer';
CREATE ROLE pool_runtime LOGIN PASSWORD 'lab_runtime';
CREATE DATABASE tenancy_native_admission OWNER tenancy_native;
REVOKE ALL ON DATABASE tenancy_native_admission FROM PUBLIC;
GRANT CONNECT ON DATABASE tenancy_native_admission TO tenancy_writer;
CREATE ROLE lab_worker LOGIN PASSWORD 'lab_service';
CREATE DATABASE lab_worker OWNER lab_worker;
REVOKE ALL ON DATABASE lab_worker FROM PUBLIC;
CREATE ROLE lab_report LOGIN PASSWORD 'lab_service';
CREATE DATABASE lab_report;
REVOKE ALL ON DATABASE lab_report FROM PUBLIC;
GRANT CONNECT ON DATABASE lab_report TO lab_report;
\connect lab_report
CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL);
INSERT INTO records VALUES (1,'native');
GRANT SELECT ON records TO lab_report;
SQL
    for name in first second; do
        "${sql[@]}" <<SQL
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
else
    if [[ $engine == mysql ]]; then
        start mysql:9.7.4.1 3306 MYSQL_ROOT_PASSWORD
        export TENANCY_TENANT_MYSQL_PORT=$port
    else
        start mariadb:12.3.4 3306 MARIADB_ROOT_PASSWORD
        export TENANCY_TENANT_MARIA_PORT=$port
    fi
    export TENANCY_NATIVE_MYSQL_PORT=$port
    sql=(podman exec -i "$id" "$engine" -h 127.0.0.1 -uroot -plab_root)
    ready "${sql[@]}" -e 'SELECT 1'
    "${sql[@]}" <<'SQL'
CREATE USER 'tenancy_native'@'%' IDENTIFIED BY 'lab_owner';
CREATE USER 'tenancy_writer'@'%' IDENTIFIED BY 'lab_writer';
CREATE USER 'pool_runtime'@'%' IDENTIFIED BY 'lab_runtime';
CREATE DATABASE tenancy_native_admission;
GRANT ALL ON tenancy_native_admission.* TO 'tenancy_native'@'%' WITH GRANT OPTION;
CREATE USER 'lab_worker'@'%' IDENTIFIED BY 'lab_service';
CREATE DATABASE lab_worker;
GRANT ALL ON lab_worker.* TO 'lab_worker'@'%';
CREATE USER 'lab_report'@'%' IDENTIFIED BY 'lab_service';
CREATE DATABASE lab_report;
CREATE TABLE lab_report.records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL);
INSERT INTO lab_report.records VALUES (1,'native');
GRANT SELECT ON lab_report.records TO 'lab_report'@'%';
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
fi

test_name="persistent_registry::native::receipts::tests::admission::native_${engine}_admission"
result=$(cargo test "${args[@]}" --lib "$test_name" -- --ignored --exact --nocapture) ||
    { echo "$result"; exit 1; }
echo "$result"
grep -q '^test result: ok. 1 passed; 0 failed; 0 ignored;' <<<"$result"
