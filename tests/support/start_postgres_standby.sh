#!/bin/sh
set -eu

# Run as the postgres OS user inside the disposable fixture container.
standby=$(mktemp -d)
pg_basebackup -h /var/run/postgresql -p 5432 -U postgres -D "$standby" -Fp -Xs -R --checkpoint=fast
pg_ctl -D "$standby" -l "$standby/standby.log" -o "-p 5433 -c listen_addresses=*" -w start
psql -h /var/run/postgresql -p 5433 -U postgres -d postgres -Atc 'SELECT pg_is_in_recovery()' | grep -Fx t
