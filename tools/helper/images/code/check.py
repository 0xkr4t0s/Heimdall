#!/usr/bin/env python3
"""Runs the repository's checks on what a session changed (card K3). A container without Claude's
sign-in runs this on the session's copy.

    check.py FOLDER BRANCH

Prints a line of JSON for each thing that happens: {"head", "uncommitted"} first, then {"running"} and
{"name", "passed", "seconds", "output"} for each check. The checks' own output goes to a file, and its
end is part of the answer when one fails.
"""

import json
import os
import re
import subprocess
import sys
import tempfile
import time

OUTPUT = 6000
# A change to one of these can break any crate.
EVERY_CRATE = (
    "Cargo.toml",
    "Cargo.lock",
    "clippy.toml",
    "rust-toolchain.toml",
    ".cargo/",
    ".sqlx/",
    "migrations/",
)
ANSI = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")


def say(**what):
    print(json.dumps(what, ensure_ascii=False), flush=True)


def git(*args):
    done = subprocess.run(["git", *args], capture_output=True, check=True)
    return done.stdout.decode("utf-8", "replace")


def crates(changed):
    """The backend's crates with a change in them. Each is named after its folder."""
    names = set()
    for path in changed:
        parts = path.split("/")
        depth = 2 if parts[0] in ("crates", "adapters") else 1
        folder = "/".join(parts[:depth])
        if parts[0] in ("crates", "adapters", "xtask") and os.path.exists(f"{folder}/Cargo.toml"):
            names.add(os.path.basename(folder))
    return sorted(names)


def plan(changed):
    """The commands for these paths, each with the folder it runs in."""
    steps = []
    everything = any(path.startswith(EVERY_CRATE) for path in changed)
    packages = crates(changed)
    if everything or packages:
        which = ["--workspace"] if everything else [a for p in packages for a in ("-p", p)]
        steps += [
            (".", ["cargo", "fmt", "--all", "--check"]),
            (".", ["cargo", "xtask", "check-layers"]),
            (".", ["cargo", "clippy", *which, "--all-targets", "--", "-D", "warnings"]),
            (".", ["cargo", "test", *which]),
        ]
    for folder, also in (("tools/helper", "crates/heimdall-helper-protocol/"), ("tools/c2pa", None)):
        if any(path.startswith((folder + "/", also or folder + "/")) for path in changed):
            steps += [
                (folder, ["cargo", "fmt", "--check"]),
                (folder, ["cargo", "clippy", "--all-targets", "--locked", "--", "-D", "warnings"]),
                (folder, ["cargo", "test", "--locked"]),
            ]
    if any(path.startswith("frontend/") for path in changed):
        steps += [
            ("frontend", ["npm", "ci", "--no-audit", "--no-fund"]),
            ("frontend", ["npm", "run", "typecheck"]),
            ("frontend", ["npm", "run", "lint"]),
            ("frontend", ["npm", "test"]),
        ]
    return steps


def run(folder, command):
    name = " ".join(command) + ("" if folder == "." else f" ({folder})")
    say(running=name)
    began = time.monotonic()
    with tempfile.TemporaryFile() as output:
        try:
            code = subprocess.run(
                command, cwd=folder, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT
            ).returncode
        except OSError as error:
            code = 1
            output.write(str(error).encode())
        end = b""
        if code:
            output.seek(max(0, output.seek(0, os.SEEK_END) - 4 * OUTPUT))
            end = output.read()
    text = ANSI.sub("", end.decode("utf-8", "replace"))[-OUTPUT:]
    say(name=name, passed=code == 0, seconds=round(time.monotonic() - began), output=text)


def main():
    folder, branch = sys.argv[1:3]
    os.chdir(folder)
    head = git("rev-parse", "--verify", "HEAD^{commit}").strip()
    base = git("merge-base", head, f"refs/remotes/origin/{branch}").strip()
    # With what isn't committed, because the checks see that too.
    status = [line for line in git("status", "--porcelain", "-z", "--no-renames").split("\0") if line]
    changed = [p for p in git("diff", "--name-only", "-z", "--no-renames", base, head).split("\0") if p]
    changed += [line[3:] for line in status]
    say(head=head, uncommitted=bool(status))
    for where, command in plan(changed):
        run(where, command)


if __name__ == "__main__":
    main()
