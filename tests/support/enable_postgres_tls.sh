#!/bin/sh
set -eu

container=$1
output_ca=$2
engine=${TENANCY_CONTAINER_ENGINE:-docker}
keys=$(mktemp -d)
trap 'rm -f "$keys/ca.key" "$keys/server.key" "$keys/server.csr" "$keys/server.crt" "$keys/server.ext" "$keys/ca.srl"; rmdir "$keys"' EXIT
umask 077

openssl req -x509 -newkey rsa:2048 -noenc -days 2 -subj '/CN=Tenancy fixture CA' \
    -addext 'basicConstraints=critical,CA:TRUE' -keyout "$keys/ca.key" -out "$output_ca" 2>/dev/null
openssl req -new -newkey rsa:2048 -noenc -subj '/CN=Tenancy fixture server' \
    -keyout "$keys/server.key" -out "$keys/server.csr" 2>/dev/null
printf '%s\n' 'subjectAltName=IP:127.0.0.1' 'extendedKeyUsage=serverAuth' > "$keys/server.ext"
openssl x509 -req -days 2 -in "$keys/server.csr" -CA "$output_ca" \
    -CAkey "$keys/ca.key" -set_serial 1 -extfile "$keys/server.ext" -out "$keys/server.crt"

"$engine" exec -i --user postgres "$container" sh -c 'umask 077; cat > /tmp/tenancy-fixture.key' < "$keys/server.key"
"$engine" exec -i --user postgres "$container" sh -c 'umask 077; cat > /tmp/tenancy-fixture.crt' < "$keys/server.crt"
"$engine" exec "$container" psql -X -v ON_ERROR_STOP=1 -U postgres -d postgres \
    -c "ALTER SYSTEM SET ssl_cert_file = '/tmp/tenancy-fixture.crt'" \
    -c "ALTER SYSTEM SET ssl_key_file = '/tmp/tenancy-fixture.key'" \
    -c "ALTER SYSTEM SET ssl = 'on'" -c 'SELECT pg_reload_conf()'

attempt=0
until [ "$("$engine" exec "$container" psql -XAt -U postgres -d postgres -c 'SHOW ssl')" = on ]; do
    attempt=$((attempt + 1))
    [ "$attempt" -lt 30 ] || exit 1
    sleep 1
done
