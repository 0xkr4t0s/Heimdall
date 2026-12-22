#!/bin/sh
# One run of a session: the services Heimdall's tests need, then Claude Code on a terminal of its own.
#   session.sh SESSION COLSxROWS
say() { printf '%s\r\n' "$*"; }

if ! [ -e /work/.copied ]; then
    say "This session never got its copy of the source. Delete it and start a new one."
    exit 0
fi
cd "/work/$1" || exit 1
# Nothing in these is worth keeping, and the last run may have ended in the middle of something.
rm -rf /work/tmp /work/postgres
mkdir -p /work/tmp
say "Starting Postgres and Redis for the tests ..."
/opt/heimdall/services.sh >/work/tmp/services.log 2>&1 ||
    say "They didn't start, so tests that need them will fail. /work/tmp/services.log says why."

# Claude Code keeps each folder's conversations in a folder with its name in it.
set -- "$1" "$2" claude
for conversation in /claude/projects/*"$1"*/*.jsonl; do
    [ -e "$conversation" ] && set -- "$1" "$2" claude --continue && break
done
shift
exec python3 -I /opt/heimdall/terminal.py "$@"
