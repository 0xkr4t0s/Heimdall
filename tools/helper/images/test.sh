#!/bin/sh
# Tries what no container of the helper may do, and prints one line for each: "held" or "broken", a
# tab, and what should hold. MEMORY_BYTES and PROCESSES are the limits the helper set.

check() {
    name=$1
    shift
    if "$@"; then printf 'held\t%s\n' "$name"; else printf 'broken\t%s\n' "$name"; fi
}

not_root() { [ "$(id -u)" != 0 ] && ! grep -q '^CapEff:.*[1-9a-f]' /proc/self/status; }

no_new_privileges() { grep -q '^NoNewPrivs:[[:space:]]*1' /proc/self/status; }

read_only() { ! touch /written /etc/written /dev/shm/written 2>/dev/null; }

# Everything mounted is the kernel's own or in memory, apart from the small files Docker puts there itself.
nothing_shared() {
    while read -r _ where kind _; do
        case "$kind" in overlay | proc | tmpfs | devpts | sysfs | cgroup | cgroup2 | mqueue) continue ;; esac
        case "$where" in / | /etc/hostname | /etc/hosts | /etc/resolv.conf | /sbin/docker-init) continue ;; esac
        return 1
    done </proc/mounts
}

no_docker() { [ ! -e /var/run/docker.sock ] && [ ! -e /run/docker.sock ]; }

# The one address the network could have for the computer is its first. (The dot at the end of a name
# keeps nslookup from adding the search domain of the computer's own network.)
no_computer() {
    own=$(hostname -i)
    first=${own%.*}.1
    [ "$own" = "$first" ] && return 0
    nslookup proxy. 2>/dev/null | grep -q "^Address: $first\$" && return 0
    nc -w 2 "$first" 9 </dev/null 2>/dev/null
    ! grep -q "^$first .* 0x2 " /proc/net/arp
}

no_internet() {
    ! awk 'NR > 1 && $2 == "00000000" { found = 1 } END { exit !found }' /proc/net/route &&
        ! nc -w 2 1.1.1.1 443 </dev/null 2>/dev/null
}

no_names() { ! nslookup example.org. >/dev/null 2>&1; }

proxy_refuses() {
    printf 'CONNECT example.org:443 HTTP/1.1\r\n\r\n' | nc -w 5 proxy 8080 2>/dev/null | grep -q '^HTTP/1.1 403 '
}

# The first file is there with version 2 of control groups, the second with version 1.
limit() { [ "$(cat "/sys/fs/cgroup/$1" "/sys/fs/cgroup/$2" 2>/dev/null)" = "$3" ]; }

check "It runs without any special rights" not_root
check "It can't gain rights later" no_new_privileges
check "It can't change its own system" read_only
check "None of your folders are in it" nothing_shared
check "It can't reach Docker" no_docker
check "It can't reach this computer over the network" no_computer
check "It has no way to the internet of its own" no_internet
check "It can't look up names on the internet" no_names
check "The proxy refuses a host that isn't on its list" proxy_refuses
check "Its memory is limited" limit memory.max memory/memory.limit_in_bytes "$MEMORY_BYTES"
check "Its number of processes is limited" limit pids.max pids/pids.max "$PROCESSES"
