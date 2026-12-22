#!/bin/sh
# The throwaway Postgres and Redis Heimdall's tests expect (deploy/docker-compose.test.yml), on the same
# ports. Without TimescaleDB, which Ubuntu doesn't have; the tests do without it. Run again, it starts
# whichever isn't running.
set -eu
data=/work/postgres
[ -s "$data/PG_VERSION" ] || {
    printf test-superuser >/work/tmp/password
    initdb --pgdata "$data" --username postgres --pwfile /work/tmp/password --auth scram-sha-256 --encoding UTF8 --locale C.UTF-8 --no-sync >/dev/null
    rm /work/tmp/password
    # No /dev/shm in a sealed container, and nothing here has to survive a crash.
    printf '%s\n' "port = 55432" "listen_addresses = '127.0.0.1'" "unix_socket_directories = '/work/tmp'" \
        "dynamic_shared_memory_type = mmap" "fsync = off" "synchronous_commit = off" "full_page_writes = off" \
        "max_connections = 300" >>"$data/postgresql.conf"
}
pg_ctl --pgdata "$data" status >/dev/null || pg_ctl --pgdata "$data" --log /work/postgres.log --wait start >/dev/null
redis-cli -p 56379 ping >/dev/null 2>&1 ||
    redis-server --bind 127.0.0.1 --port 56379 --save '' --appendonly no --daemonize yes --dir /work/tmp --logfile /work/redis.log >/dev/null
export PGHOST=127.0.0.1 PGPORT=55432 PGPASSWORD=test-superuser POSTGRES_USER=postgres
[ "$(psql -U postgres -Atc "SELECT count(*) FROM pg_database WHERE datname = 'heimdall'")" = 1 ] ||
    sed '/timescaledb/d' deploy/postgres/init/01-heimdall.sh |
    HEIMDALL_DB_OWNER_PASSWORD=test-owner HEIMDALL_DB_APP_PASSWORD=test-app bash >/dev/null
