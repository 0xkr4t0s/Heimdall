#!/usr/bin/env bash
# Creates the Heimdall database and its two roles on first start (06 §5, 05 §3):
#   heimdall      owns the schema and runs migrations
#   heimdall_app  runtime role; migrations grant it everything except UPDATE/DELETE on the audit log
set -euo pipefail

: "${HEIMDALL_DB_OWNER_PASSWORD:?set HEIMDALL_DB_OWNER_PASSWORD}"
: "${HEIMDALL_DB_APP_PASSWORD:?set HEIMDALL_DB_APP_PASSWORD}"

psql -v ON_ERROR_STOP=1 --username "${POSTGRES_USER:-postgres}" \
  -v owner_pw="$HEIMDALL_DB_OWNER_PASSWORD" -v app_pw="$HEIMDALL_DB_APP_PASSWORD" <<'SQL'
CREATE ROLE heimdall LOGIN PASSWORD :'owner_pw';
CREATE ROLE heimdall_app LOGIN PASSWORD :'app_pw';
CREATE DATABASE heimdall OWNER heimdall;
\connect heimdall
CREATE EXTENSION IF NOT EXISTS timescaledb;
CREATE EXTENSION IF NOT EXISTS postgis;
CREATE EXTENSION IF NOT EXISTS pg_trgm;
REVOKE ALL ON DATABASE heimdall FROM PUBLIC;
GRANT CONNECT ON DATABASE heimdall TO heimdall_app;
SQL
