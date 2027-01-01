#!/bin/sh
set -eu

case "${1:-}" in
    mysql)
        image=docker.io/library/mysql:9.7.4.1
        client=mysql
        status='SHOW BINARY LOG STATUS'
        ;;
    mariadb)
        image=docker.io/library/mariadb:12.3.4
        client=mariadb
        status='SHOW MASTER STATUS'
        ;;
    *)
        echo 'Select mysql or mariadb.' >&2
        exit 2
        ;;
esac

flavor=$1
engine=${TENANCY_CONTAINER_ENGINE:-docker}
fixture_dir=$(mktemp -d)
network=tenancy-replica-${fixture_dir##*.}
writer=$network-writer
reader=$network-reader

cleanup() {
    "$engine" rm -f "$reader" "$writer" >/dev/null 2>&1 || true
    "$engine" network rm "$network" >/dev/null 2>&1 || true
    rmdir "$fixture_dir"
}

trap cleanup EXIT
trap 'exit 143' TERM
"$engine" network create "$network" >/dev/null
"$engine" run -d --name "$writer" --network "$network" --network-alias writer \
    -p 127.0.0.1::3306 -e MYSQL_ROOT_PASSWORD=fixture-admin -e MARIADB_ROOT_PASSWORD=fixture-admin \
    "$image" --server-id=11 --log-bin=tenancy-fixture >/dev/null
"$engine" run -d --name "$reader" --network "$network" \
    -p 127.0.0.1::3306 -e MYSQL_ROOT_PASSWORD=fixture-admin -e MARIADB_ROOT_PASSWORD=fixture-admin \
    "$image" --server-id=12 --read-only=ON >/dev/null

sql() {
    container=$1
    shift
    "$engine" exec -i -e MYSQL_PWD=fixture-admin "$container" "$client" \
        --protocol=TCP --host=127.0.0.1 --user=root --batch --skip-column-names "$@"
}

await_sql() {
    target=$1
    statement=$2
    expected=$3
    counter=0
    until result=$(sql "$target" -e "$statement" 2>/dev/null) && [ "$result" = "$expected" ]; do
        counter=$((counter + 1))
        if [ "$counter" -ge 120 ]; then
            sql "$target" -e "$statement" || true
            "$engine" logs --tail 25 "$target" >&2
            exit 1
        fi
        sleep 1
    done
}

await_sql "$writer" 'SELECT 1' 1
await_sql "$reader" 'SELECT 1' 1

sql "$writer" <<'SQL'
CREATE USER 'tenancy_replication'@'%' IDENTIFIED BY 'fixture-replication';
GRANT REPLICATION SLAVE ON *.* TO 'tenancy_replication'@'%';
SQL
state=$(sql "$writer" -e "$status")
file=$(printf '%s\n' "$state" | awk 'NR == 1 {print $1}')
offset=$(printf '%s\n' "$state" | awk 'NR == 1 {print $2}')
case "$file" in
    tenancy-fixture.[0-9][0-9][0-9][0-9][0-9][0-9]) ;;
    *) echo 'Unexpected fixture binary log.' >&2; exit 1 ;;
esac
case "$offset" in
    ''|*[!0-9]*) echo 'Unexpected fixture binary log offset.' >&2; exit 1 ;;
esac

if [ "$flavor" = mysql ]; then
    sql "$reader" <<SQL
CHANGE REPLICATION SOURCE TO
  SOURCE_HOST='writer', SOURCE_PORT=3306,
  SOURCE_USER='tenancy_replication', SOURCE_PASSWORD='fixture-replication',
  SOURCE_LOG_FILE='$file', SOURCE_LOG_POS=$offset, GET_SOURCE_PUBLIC_KEY=1;
START REPLICA;
SQL
else
    sql "$reader" <<SQL
CHANGE MASTER TO
  MASTER_HOST='writer', MASTER_PORT=3306,
  MASTER_USER='tenancy_replication', MASTER_PASSWORD='fixture-replication',
  MASTER_LOG_FILE='$file', MASTER_LOG_POS=$offset, MASTER_USE_GTID=no;
START SLAVE;
SQL
fi

sql "$writer" <<'SQL'
CREATE DATABASE replica_tenant_a;
CREATE DATABASE replica_tenant_b;
CREATE USER 'replica_a'@'%' IDENTIFIED BY 'fixture-replica-a';
CREATE USER 'replica_b'@'%' IDENTIFIED BY 'fixture-replica-b';
CREATE TABLE replica_tenant_a.records (id BIGINT PRIMARY KEY, marker VARCHAR(40) NOT NULL);
CREATE TABLE replica_tenant_b.records (id BIGINT PRIMARY KEY, marker VARCHAR(40) NOT NULL);
INSERT INTO replica_tenant_a.records VALUES (1, 'A');
INSERT INTO replica_tenant_b.records VALUES (1, 'B');
CREATE TABLE replica_tenant_a.routing (id BIGINT PRIMARY KEY, marker VARCHAR(40) NOT NULL);
INSERT INTO replica_tenant_a.routing VALUES (1, 'writer');
GRANT SELECT, UPDATE ON replica_tenant_a.records TO 'replica_a'@'%';
GRANT SELECT ON replica_tenant_a.routing TO 'replica_a'@'%';
GRANT SELECT, UPDATE ON replica_tenant_b.records TO 'replica_b'@'%';
SQL

await_sql "$reader" 'SELECT marker FROM replica_tenant_a.routing WHERE id=1' writer
await_sql "$reader" "SELECT COUNT(*) FROM information_schema.TABLE_PRIVILEGES WHERE TABLE_SCHEMA = 'replica_tenant_b' AND GRANTEE = CONCAT(QUOTE('replica_b'), '@', QUOTE('%'))" 2
sql "$reader" <<'SQL'
SET SESSION sql_log_bin = 0;
UPDATE replica_tenant_a.routing SET marker = 'reader' WHERE id = 1;
SQL

TENANCY_MYSQL_FLAVOR=$flavor
TENANCY_MYSQL_PORT=$("$engine" port "$writer" 3306/tcp | sed 's/.*://')
TENANCY_MYSQL_REPLICA_PORT=$("$engine" port "$reader" 3306/tcp | sed 's/.*://')
export TENANCY_MYSQL_FLAVOR TENANCY_MYSQL_PORT TENANCY_MYSQL_REPLICA_PORT
if [ "${2:-}" = full ]; then
    cargo test --locked --all-features
    exit 0
fi
cargo test --locked --features mysql --test mysql_isolation --test mysql_replica -- --nocapture
cargo test --locked --features mysql --test configured_install configured_mysql_install -- --ignored
cargo test --locked --features mysql --test configured_run configured_mysql_reports -- --ignored
if [ -n "${TENANCY_SCAFFOLD:-}" ]; then
    TENANCY_DRIVER=$flavor TENANCY_PORT=$TENANCY_MYSQL_PORT cargo test --locked \
        --features installer --test install laravel_scaffold -- --ignored
fi
