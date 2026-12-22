#!/bin/sh
# Stands in for `gh` in tests/change.rs. Files beside this link:
#   gh-log     what it was asked for
#   gh-body    the last new pull request
#   pulls      the open pull requests it answers with
#   gh-refuse  it isn't signed in
here=$(dirname "$0")
echo "$*" >>"$here/gh-log"
[ -e "$here/gh-refuse" ] && echo "gh: not signed in; run gh auth login" >&2 && exit 4
case "$*" in
*"--method GET"*) cat "$here/pulls" 2>/dev/null || echo '[]' ;;
*"--method POST"*) cat >"$here/gh-body" && echo '{"html_url": "https://github.com/me/heimdall/pull/7"}' ;;
esac
