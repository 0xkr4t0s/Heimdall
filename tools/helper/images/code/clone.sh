#!/bin/sh
# A fresh copy of the source for a new session, on a branch of its own. Runs in a container without
# Claude's sign-in that reaches the repository's host and nothing else.
#   clone.sh SESSION REPOSITORY BRANCH
set -eu
mkdir -p /work/home
git config --global user.name "Claude Code"
git config --global user.email "code@localhost"
git clone --quiet --branch "$3" -- "$2" "/work/$1"
cd "/work/$1"
git switch --quiet --create "code/$1"
touch /work/.copied
