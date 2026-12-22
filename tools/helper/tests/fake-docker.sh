#!/bin/sh
# Stands in for `docker` in tests/containers.rs and tests/link.rs, which run without Docker. A test
# links to it as `docker` in a folder of its own; what it was asked for is written to `log` there, and
# files there change what it does:
#   version  the version it answers with
#   refuse   the start of a command that fails
#   output   what the container prints
#   hang     the container never ends
#   mute     the proxy never says it is ready
#   exit     the container's exit code
#   left     what an earlier helper left behind
here=$(dirname "$0")
echo "$*" >>"$here/log"
if [ -e "$here/refuse" ]; then
    case "$*" in "$(cat "$here/refuse")"*) echo "refused" >&2 && exit 1 ;; esac
fi
case "$1 $2" in
"version --format") cat "$here/version" 2>/dev/null || echo 28.0.1 ;;
"ps --all" | "network ls") cat "$here/left" 2>/dev/null ;;
"start --attach")
    case "$3" in
    *-proxy)
        [ -e "$here/mute" ] || echo ready
        exec sleep 60
        ;;
    esac
    cat "$here/output" 2>/dev/null
    [ -e "$here/hang" ] && exec sleep 60
    exit "$(cat "$here/exit" 2>/dev/null || echo 0)"
    ;;
esac
exit 0
