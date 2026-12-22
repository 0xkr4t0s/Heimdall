#!/bin/sh
# The checks of a session (check.py), with the services Heimdall's tests need.
#   check.sh FOLDER BRANCH
set -eu
cd "$1"
rm -rf /work/tmp /work/postgres
mkdir -p /work/tmp
# Without them the tests that need them fail and say so.
/opt/heimdall/services.sh >/work/tmp/services.log 2>&1 || true
exec python3 -I /opt/heimdall/check.py "$1" "$2"
