#!/bin/sh
# Takes a session's change out: what it has committed since the source was copied. Runs in a container
# without a network and without Claude's sign-in. The helper believes nothing of what this prints: it
# applies the patch to its own copy of the source and shows what came of it.
#   change.sh FOLDER BRANCH
# Prints the commit it starts from, the last commit, the files that aren't committed and the commits'
# messages (both in base64, separated by zero bytes), a line each, and then the patch.
set -eu
cd "$1"
# The session's own settings for Git are Claude Code's to change; without them the patch is a plain one.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_OPTIONAL_LOCKS=0
plain() { git -c core.fsmonitor=false -c core.quotePath=true "$@"; }
head=$(plain rev-parse --verify 'HEAD^{commit}')
base=$(plain merge-base "$head" "refs/remotes/origin/$2") || {
    echo "the session's branch has nothing in common with the source it was copied from" >&2
    exit 1
}
printf '%s\n%s\n' "$base" "$head"
plain status --porcelain -z --no-renames | head -c 20000 | base64 | tr -d '\n'
echo
plain log --reverse --format=%B%x00 "$base..$head" | head -c 20000 | base64 | tr -d '\n'
echo
exec git -c core.fsmonitor=false diff --binary --full-index --no-renames --no-ext-diff --no-textconv \
    --no-color --src-prefix=a/ --dst-prefix=b/ "$base" "$head"
