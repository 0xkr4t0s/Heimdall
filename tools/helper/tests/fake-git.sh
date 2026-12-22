#!/bin/sh
# Stands in for the operator's `git` in tests/change.rs: the real one, with a `gitconfig` beside this
# link in place of the operator's settings when the helper reads those.
here=$(dirname "$0")
[ "${GIT_CONFIG_GLOBAL:-}" = /dev/null ] || export GIT_CONFIG_GLOBAL="$here/gitconfig" GIT_CONFIG_NOSYSTEM=1
exec git "$@"
