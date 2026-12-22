#!/usr/bin/env python3
"""Checks a Heimdall case export without Heimdall and without a network connection (docs/05 §7).

    python3 verify_export.py export.zip
    python3 verify_export.py export.zip --stamp export.zip.tsr --root authority.pem

It hashes every file again and compares it with manifest.sha256 and manifest.json, recomputes the hash
of every audit entry, and checks trusted time stamps with `openssl` when that is installed. The export
is read, never unpacked. Standard library only; Python 3.9 or newer.

Exit status: 0 when nothing is wrong, 1 when something is, 2 when the file isn't an export.

What it can't show: an export made up from nothing agrees with itself. A time stamp from an authority
you trust does show that the export existed at that time, so compare the root certificates listed at
the end with the ones the authority publishes.
"""

from __future__ import annotations

import argparse
import base64
import binascii
import hashlib
import json
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from datetime import datetime, timezone
from pathlib import Path
from typing import IO, Any

LIST = "manifest.sha256"
MANIFEST = "manifest.json"
AUDIT = "audit.jsonl"
VERSION = 1
CHUNK = 1024 * 1024
# The files read whole. Evidence is only hashed, a piece at a time.
MAX_TEXT = 512 * 1024 * 1024
GENESIS = "0" * 64
SHA256 = re.compile(r"[0-9a-f]{64}")


class NotAnExport(Exception):
    """The file can't be read as an export."""


class Export:
    """The files of an export, in its ZIP or in a folder it was unpacked to."""

    def __init__(self, path: Path) -> None:
        self.folder = path if path.is_dir() else None
        self.zip: zipfile.ZipFile | None = None
        if self.folder is not None:
            self.names = sorted(
                p.relative_to(path).as_posix() for p in path.rglob("*") if p.is_symlink() or not p.is_dir()
            )
            return
        try:
            self.zip = zipfile.ZipFile(path)
        except (OSError, zipfile.BadZipFile) as err:
            raise NotAnExport(f"{path}: {err}") from err
        self.names = [info.filename for info in self.zip.infolist() if not info.is_dir()]

    def open(self, name: str) -> IO[bytes]:
        if self.zip is not None:
            return self.zip.open(name)
        assert self.folder is not None
        path = self.folder / name
        if path.is_symlink():
            raise OSError("it is a link, not a file")
        return path.open("rb")

    def sha256(self, name: str) -> str:
        digest = hashlib.sha256()
        with self.open(name) as file:
            while piece := file.read(CHUNK):
                digest.update(piece)
        return digest.hexdigest()

    def text(self, name: str) -> str:
        if name not in self.names:
            raise NotAnExport(f"there is no {name}, so this is not a Heimdall case export")
        with self.open(name) as file:
            raw = file.read(MAX_TEXT + 1)
        if len(raw) > MAX_TEXT:
            raise NotAnExport(f"{name} is too large to read")
        try:
            return raw.decode("utf-8")
        except UnicodeDecodeError as err:
            raise NotAnExport(f"{name} is not UTF-8") from err


class Report:
    def __init__(self) -> None:
        self.problems = 0
        self.unchecked = 0

    def ok(self, text: str) -> None:
        print(f"ok       {text}")

    def note(self, text: str) -> None:
        print(f"note     {text}")

    def bad(self, text: str) -> None:
        self.problems += 1
        print(f"WRONG    {text}")

    def skip(self, text: str) -> None:
        self.unchecked += 1
        print(f"skipped  {text}")


def is_sha256(value: Any) -> bool:
    return isinstance(value, str) and SHA256.fullmatch(value) is not None


def check_files(export: Export, report: Report) -> dict[str, str]:
    """Every file against manifest.sha256, both ways. Returns the hashes found."""
    listed: dict[str, str] = {}
    for line in export.text(LIST).splitlines():
        sha256, gap, name = line[:64], line[64:66], line[66:]
        if not is_sha256(sha256) or gap != "  " or not name or name in listed:
            raise NotAnExport(f"{LIST} has a line that can't be read: {line[:100]!r}")
        listed[name] = sha256
    before = report.problems
    twice = {name for name in export.names if export.names.count(name) > 1} if len(
        set(export.names)
    ) != len(export.names) else set()
    for name in sorted(twice):
        report.bad(f"{name} is in the export twice")
    found: dict[str, str] = {}
    for name, expected in listed.items():
        if name not in export.names:
            report.bad(f"{name} is missing")
            continue
        try:
            found[name] = export.sha256(name)
        except (OSError, zipfile.BadZipFile, RuntimeError) as err:
            report.bad(f"{name} can't be read: {err}")
            continue
        if found[name] != expected:
            report.bad(f"{name} was changed: it hashes to {found[name]}, the list says {expected}")
    for name in sorted(set(export.names) - set(listed) - {LIST}):
        report.bad(f"{name} is not in {LIST}")
    if report.problems == before:
        report.ok(f"{len(listed)} files match {LIST}")
    return found


def check_evidence(manifest: dict[str, Any], found: dict[str, str], report: Report) -> dict[str, Any]:
    """The evidence manifest.json describes against the files. Returns the items by hash."""
    before = report.problems
    items: dict[str, Any] = {}
    for item in manifest["evidence"]:
        name, sha256 = item.get("file"), item.get("sha256")
        if not is_sha256(sha256) or not isinstance(name, str) or sha256 in items:
            report.bad(f"{MANIFEST} lists an item that can't be read: {str(name)[:100]!r}")
            continue
        items[sha256] = item
        if name not in found:
            report.bad(f"{name} is in {MANIFEST} but not in the export")
        elif found[name] != sha256:
            report.bad(f"{name} is not the file that was captured as {sha256}")
    files = {item["file"] for item in items.values()}
    for name in sorted(n for n in found if n.startswith("evidence/") and n not in files):
        report.bad(f"{name} is not described in {MANIFEST}")
    shown = manifest.get("report") or {}
    if found.get(shown.get("file", "")) != shown.get("sha256"):
        report.bad(f"the report is not the one {MANIFEST} describes")
    if report.problems == before:
        report.ok(f"{len(items)} evidence files have the hash they were captured with")
    return items


def check_bundles(manifest: dict[str, Any], items: dict[str, Any], report: Report) -> None:
    left_out = {item.get("sha256"): item.get("why") for item in manifest.get("left_out", [])}
    bundles = manifest.get("bundles", [])
    before = report.problems
    for bundle in bundles:
        parts = [("manifest", bundle.get("manifest")), ("located media", bundle.get("subject"))]
        parts += [(part.get("role"), part.get("sha256")) for part in bundle.get("parts", [])]
        for role, sha256 in parts:
            if sha256 is None or sha256 in items:
                continue
            if sha256 in left_out:
                report.note(f"a location's {role} {sha256} is not in the export: {left_out[sha256]}")
            else:
                report.bad(f"a location's {role} {sha256} is missing")
    if bundles and report.problems == before:
        report.ok(f"{len(bundles)} location bundles are complete, or say what they lack")


def canonical(value: Any) -> str:
    """The JSON the audit log hashes: sorted keys, no spaces, UTF-8."""
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def check_audit(export: Export, manifest: dict[str, Any], report: Report) -> None:
    """Each entry's hash over its content, and the links between neighbours.

    The log is one chain for all cases, so entries of other cases are missing between these. Where two
    ids follow each other, the later entry must name the hash of the earlier.
    """
    before = report.problems
    said = manifest.get("audit") or {}
    rows = links = 0
    last_id, last_hash = 0, GENESIS
    for number, line in enumerate(export.text(AUDIT).splitlines(), 1):
        try:
            entry = json.loads(line)
            row_id, row_hash, row = int(entry["id"]), entry["row_hash"], entry["row"]
            prev_hash = row["prev_hash"]
        except (ValueError, KeyError, TypeError) as err:
            report.bad(f"{AUDIT} line {number} can't be read: {err}")
            continue
        rows += 1
        if hashlib.sha256((prev_hash + canonical(row)).encode("utf-8")).hexdigest() != row_hash:
            report.bad(f"audit entry {row_id} was changed: its content doesn't give its hash")
        if row_id <= last_id:
            report.bad(f"audit entry {row_id} is out of order")
        elif row_id == last_id + 1:
            links += 1
            if prev_hash != last_hash:
                report.bad(f"audit entry {row_id} doesn't follow entry {last_id}")
        last_id, last_hash = row_id, row_hash
    if rows != said.get("rows"):
        report.bad(f"{AUDIT} has {rows} entries, {MANIFEST} says {said.get('rows')}")
    chain = said.get("chain") or {}
    if not chain.get("ok"):
        report.bad(f"the audit log was already broken at entry {chain.get('broken_at_id')} when this was exported")
    head = said.get("head")
    if head and rows and last_id == head.get("id") and last_hash != head.get("row_hash"):
        report.bad(f"audit entry {last_id} is not the one the log ended with")
    if report.problems == before:
        report.ok(f"{rows} audit entries have the hash their content gives, {links} linked to the one before")
    if said.get("withheld"):
        report.note(f"{said['withheld']} audit entries about things outside the export were left out")


def run_openssl(openssl: str, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(  # noqa: S603
        [openssl, *args], capture_output=True, text=True, errors="replace", timeout=60, check=False
    )


def verify_stamp(openssl: str, token: Path, sha256: str, root: Path, at: datetime) -> str | None:
    """`openssl ts -verify` as of the token's time. Returns what is wrong."""
    seconds = str(int(at.timestamp()))
    done = run_openssl(
        openssl, "ts", "-verify", "-digest", sha256, "-in", str(token), "-CAfile", str(root), "-attime", seconds
    )
    if done.returncode == 0 and "Verification: OK" in done.stdout + done.stderr:
        return None
    lines = [line for line in done.stderr.splitlines() if line.strip() and not line.startswith("Using")]
    return lines[-1] if lines else f"openssl ended with status {done.returncode}"


def token_time(openssl: str, token: Path) -> datetime | None:
    """The time a token states."""
    shown = run_openssl(openssl, "ts", "-reply", "-in", str(token), "-text").stdout
    match = re.search(r"^Time stamp: (\w{3}) +(\d+) (\d+):(\d+):(\d+)(?:\.\d+)? (\d{4}) GMT", shown, re.MULTILINE)
    if match is None:
        return None
    month, day, hour, minute, second, year = match.groups()
    months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
    if month not in months:
        return None
    try:
        return datetime(
            int(year), months.index(month) + 1, int(day), int(hour), int(minute), int(second), tzinfo=timezone.utc
        )
    except ValueError:
        return None


def fingerprint(pem: str) -> str | None:
    """SHA-256 of a certificate, the fingerprint authorities publish."""
    match = re.search(r"-----BEGIN CERTIFICATE-----(.+?)-----END CERTIFICATE-----", pem, re.DOTALL)
    if match is None:
        return None
    try:
        return hashlib.sha256(base64.b64decode("".join(match.group(1).split()), validate=True)).hexdigest()
    except binascii.Error:
        return None


def check_stamps(
    export: Export,
    items: dict[str, Any],
    outer: tuple[str, Path, Path] | None,
    openssl: str | None,
    report: Report,
) -> None:
    """The tokens inside the export, and `outer`: the export's own hash, its token and the root."""
    tokens = [i for i in items.values() if (i.get("transform") or {}).get("tool") == "rfc3161"]
    if not tokens and outer is None:
        report.note("the export holds no trusted time stamps")
        return
    if openssl is None:
        count = len(tokens) + (outer is not None)
        report.skip(f"{count} trusted time stamps: checking them needs the openssl program")
        return
    roots: dict[str, str] = {}
    checked = 0
    before = report.problems
    with tempfile.TemporaryDirectory() as scratch:
        token, root = Path(scratch, "token.tsr"), Path(scratch, "root.pem")
        for item in tokens:
            name = f"the time stamp {item['file']}"
            subject, pem = item.get("derived_from"), item["transform"].get("root_pem")
            if not is_sha256(subject) or not isinstance(pem, str):
                report.bad(f"{name} doesn't say what it is for or what checks it")
                continue
            if subject not in items:
                report.bad(f"{name} is for {subject}, which is not in the export")
                continue
            try:
                with export.open(item["file"]) as file:
                    token.write_bytes(file.read(CHUNK))
            except (KeyError, OSError, zipfile.BadZipFile):
                continue  # reported as missing already
            root.write_text(pem, encoding="ascii", errors="replace")
            at = token_time(openssl, token)
            why = "it states no time" if at is None else verify_stamp(openssl, token, subject, root, at)
            if at is None or why is not None:
                report.bad(f"{name} doesn't hold: {why}")
                continue
            checked += 1
            roots[fingerprint(pem) or "unreadable"] = f"{at:%Y-%m-%d %H:%M:%S} UTC"
        if checked and report.problems == before:
            report.ok(f"{checked} trusted time stamps hold")
        if outer is not None:
            sha256, given, authority = outer
            at = token_time(openssl, given)
            why = "it states no time" if at is None else verify_stamp(openssl, given, sha256, authority, at)
            if at is None or why is not None:
                report.bad(f"the export's own time stamp doesn't hold: {why}")
            else:
                report.ok(f"the whole export existed on {at:%Y-%m-%d %H:%M:%S} UTC, says the authority")
    for sha256 in sorted(roots):
        report.note(f"root certificate of the time stamps inside, SHA-256 {sha256}")


def read_manifest(export: Export) -> dict[str, Any]:
    try:
        manifest = json.loads(export.text(MANIFEST))
    except ValueError as err:
        raise NotAnExport(f"{MANIFEST} can't be read: {err}") from err
    if not isinstance(manifest, dict) or manifest.get("type") != "case_export":
        raise NotAnExport(f"{MANIFEST} doesn't describe a case export")
    if manifest.get("version") != VERSION:
        raise NotAnExport(f"the export has version {manifest.get('version')}; this script reads version {VERSION}")
    if not isinstance(manifest.get("evidence"), list) or not all(isinstance(i, dict) for i in manifest["evidence"]):
        raise NotAnExport(f"{MANIFEST} has no list of evidence")
    return manifest


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Check a Heimdall case export offline.")
    parser.add_argument("export", type=Path, help="the ZIP, or the folder it was unpacked to")
    parser.add_argument("--stamp", type=Path, help="the time stamp (.tsr) over the ZIP itself")
    parser.add_argument("--root", type=Path, help="the authority's root certificate (PEM), for --stamp")
    parser.add_argument("--openssl", default="openssl", help="the openssl program")
    args = parser.parse_args(argv)
    if (args.stamp is None) != (args.root is None):
        parser.error("--stamp and --root go together")
    if args.stamp is not None and args.export.is_dir():
        parser.error("--stamp is for the ZIP, not for a folder")
    report = Report()
    try:
        export = Export(args.export)
        manifest = read_manifest(export)
        print(f"{manifest.get('title')} (made {manifest.get('created_at')} by {manifest.get('generator')})")
        found = check_files(export, report)
        items = check_evidence(manifest, found, report)
        check_bundles(manifest, items, report)
        check_audit(export, manifest, report)
        outer = None
        if args.stamp is not None:
            digest = hashlib.sha256()
            with args.export.open("rb") as file:
                while piece := file.read(CHUNK):
                    digest.update(piece)
            outer = (digest.hexdigest(), args.stamp, args.root)
        check_stamps(export, items, outer, shutil.which(args.openssl), report)
    except (NotAnExport, OSError, zipfile.BadZipFile) as err:
        print(f"This can't be checked: {err}", file=sys.stderr)
        return 2
    if report.problems:
        print(f"\n{report.problems} problem{'' if report.problems == 1 else 's'} found.")
        return 1
    print("\nNothing is wrong." + (" Some checks were skipped." if report.unchecked else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main())
