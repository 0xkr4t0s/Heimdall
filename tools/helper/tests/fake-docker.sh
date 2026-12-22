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
#   change   what a container with an open input prints, in place of its input
#   left     what an earlier helper left behind
#   answer   what a subscription's container answers to its first line, which goes to `asked`
#   after    what it answers to its second one
#   volumes, inspect, df-volumes, df-images, images   what it answers about its volumes and images
here=$(dirname "$0")
echo "$*" >>"$here/log"
if [ -e "$here/refuse" ]; then
    case "$*" in "$(cat "$here/refuse")"*) echo "refused" >&2 && exit 1 ;; esac
fi
case "$1 $2" in
"version --format") cat "$here/version" 2>/dev/null || echo 28.0.1 ;;
"ps --all" | "network ls") cat "$here/left" 2>/dev/null ;;
"volume ls") cat "$here/volumes" 2>/dev/null ;;
"volume inspect") cat "$here/inspect" ;;
"system df")
    case "$*" in *Volumes*) cat "$here/df-volumes" ;; *) cat "$here/df-images" ;; esac
    ;;
"image ls") cat "$here/images" 2>/dev/null ;;
"start --attach")
    case "$*" in
    *-proxy)
        [ -e "$here/mute" ] || echo ready
        exec sleep 60
        ;;
    # Its input is open: what comes in goes out, until it is closed.
    *--interactive*)
        [ -e "$here/change" ] && exec cat "$here/change"
        if [ -e "$here/answer" ]; then
            head -n 1 >>"$here/asked"
            cat "$here/answer"
            [ -e "$here/after" ] || exit 0
            head -n 1 >>"$here/asked"
            cat "$here/after"
            exit 0
        fi
        [ -e "$here/hang" ] || exec cat
        ;;
    esac
    cat "$here/output" 2>/dev/null
    [ -e "$here/hang" ] && exec sleep 60
    exit "$(cat "$here/exit" 2>/dev/null || echo 0)"
    ;;
esac
exit 0
