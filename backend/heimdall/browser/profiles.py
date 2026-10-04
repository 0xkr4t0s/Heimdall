"""Persistent browser profiles (04 §5.1, 10-runbook §6).

Each source_key has numbered profiles in <root>/<source_key>/<n>. A run leases one profile for its
whole duration (a Redis key with a TTL), so two runs never share a profile. Recycling moves the
directory to <root>/.archive and starts a fresh one; archives are pruned after `archive_keep_days`.
"""

from __future__ import annotations

import asyncio
import json
import re
import shutil
import time
from dataclasses import dataclass
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any

from redis.asyncio import Redis

from heimdall.core.config import BrowserSettings
from heimdall.core.errors import InvalidInput, SourceUnavailable
from heimdall.core.timeutil import utcnow

_SOURCE_KEY = re.compile(r"^[a-z0-9][a-z0-9_.-]{0,63}$")
_META = "heimdall-profile.json"
# Chromium refuses a profile whose lock names another host, and each container has a new hostname.
# The lease guarantees no other browser has the profile open, so stale locks can go.
_CHROMIUM_LOCKS = ("SingletonLock", "SingletonCookie", "SingletonSocket")

# Compare-and-delete, so a run only ever releases its own lease.
_RELEASE = "if redis.call('get', KEYS[1]) == ARGV[1] then return redis.call('del', KEYS[1]) else return 0 end"
# Count one run; ARGV[1] is 1 when it succeeded. Returns {runs, consecutive_failures}.
_RECORD = """
local runs = redis.call('HINCRBY', KEYS[1], 'runs', 1)
local failures = 0
if ARGV[1] == '1' then
  redis.call('HSET', KEYS[1], 'consecutive_failures', 0)
else
  failures = redis.call('HINCRBY', KEYS[1], 'consecutive_failures', 1)
end
return {runs, failures}
"""


@dataclass(frozen=True)
class Profile:
    source_key: str
    index: int
    path: Path

    @property
    def label(self) -> str:
        return f"{self.source_key}/{self.index}"


class ProfileStore:
    """The profile directories. No Redis: the CLI uses this directly."""

    def __init__(self, root: Path, *, archive_keep_days: int = 7) -> None:
        self.root = root
        self.archive_keep_days = archive_keep_days

    def _dir(self, source_key: str) -> Path:
        if not _SOURCE_KEY.match(source_key):
            raise InvalidInput(f"invalid source key {source_key!r}")
        return self.root / source_key

    def get(self, source_key: str, index: int) -> Profile:
        return Profile(source_key, index, self._dir(source_key) / str(index))

    def indexes(self, source_key: str) -> list[int]:
        base = self._dir(source_key)
        if not base.is_dir():
            return []
        return sorted(int(p.name) for p in base.iterdir() if p.is_dir() and p.name.isdigit())

    def source_keys(self) -> list[str]:
        if not self.root.is_dir():
            return []
        return sorted(p.name for p in self.root.iterdir() if p.is_dir() and _SOURCE_KEY.match(p.name))

    def ensure(self, source_key: str, count: int) -> list[Profile]:
        """Make sure profiles 0..count-1 exist; returns every profile of the source."""
        for index in range(count):
            self._create(self.get(source_key, index))
        return [self.get(source_key, i) for i in self.indexes(source_key)]

    def add(self, source_key: str) -> Profile:
        existing = self.indexes(source_key)
        profile = self.get(source_key, (existing[-1] + 1) if existing else 0)
        self._create(profile)
        return profile

    def recycle(self, profile: Profile) -> Path | None:
        """Archive the profile's directory and create a fresh, empty one. Returns the archive path."""
        archived: Path | None = None
        if profile.path.exists():
            stamp = utcnow().strftime("%Y%m%dT%H%M%S%fZ")
            archived = self.root / ".archive" / f"{profile.source_key}-{profile.index}-{stamp}"
            archived.parent.mkdir(parents=True, exist_ok=True)
            profile.path.rename(archived)
        self._create(profile)
        self.prune_archive()
        return archived

    def prune_archive(self) -> int:
        archive = self.root / ".archive"
        if not archive.is_dir():
            return 0
        cutoff = time.time() - timedelta(days=self.archive_keep_days).total_seconds()
        removed = 0
        for entry in archive.iterdir():
            if entry.stat().st_mtime < cutoff:
                shutil.rmtree(entry, ignore_errors=True)
                removed += 1
        return removed

    def info(self, profile: Profile) -> dict[str, Any]:
        try:
            return json.loads((profile.path / _META).read_text())
        except (OSError, ValueError):
            return {}

    def clear_locks(self, profile: Profile) -> None:
        for name in _CHROMIUM_LOCKS:
            (profile.path / name).unlink(missing_ok=True)

    def _create(self, profile: Profile) -> None:
        if profile.path.is_dir():
            return
        profile.path.mkdir(parents=True, mode=0o700)
        meta = {"source_key": profile.source_key, "index": profile.index, "created_at": utcnow().isoformat()}
        (profile.path / _META).write_text(json.dumps(meta))


@dataclass(frozen=True)
class ProfileStats:
    runs: int
    consecutive_failures: int


class ProfilePool:
    """Leases, run statistics and the recycle policy, shared by all browser workers through Redis."""

    def __init__(self, store: ProfileStore, redis: Redis, settings: BrowserSettings) -> None:
        self.store = store
        self.redis = redis
        self.settings = settings
        self._release: Any = redis.register_script(_RELEASE)
        self._record: Any = redis.register_script(_RECORD)
        self._r: Any = redis  # redis-py's stubs type hash commands as sync-or-async

    @staticmethod
    def _lease_key(p: Profile) -> str:
        return f"browser:lease:{p.source_key}:{p.index}"

    @staticmethod
    def _stats_key(p: Profile) -> str:
        return f"browser:stats:{p.source_key}:{p.index}"

    async def lease(self, source_key: str, *, min_profiles: int, holder: str, ttl_s: float) -> Profile:
        """Take a free profile, creating up to `min_profiles`. Waits up to `lease_wait_s` for one."""
        deadline = time.monotonic() + self.settings.lease_wait_s
        while True:
            profiles = await asyncio.to_thread(self.store.ensure, source_key, max(1, min_profiles))
            for profile in profiles:
                if await self.redis.set(self._lease_key(profile), holder, nx=True, ex=max(1, int(ttl_s))):
                    await asyncio.to_thread(self.store.clear_locks, profile)
                    return profile
            if time.monotonic() > deadline:
                raise SourceUnavailable(f"no free browser profile for {source_key}")
            await asyncio.sleep(0.5)

    async def release(self, profile: Profile, holder: str) -> None:
        await self._release(keys=[self._lease_key(profile)], args=[holder])

    async def leased_by(self, profile: Profile) -> str | None:
        value = await self.redis.get(self._lease_key(profile))
        return value.decode() if isinstance(value, bytes) else value

    async def stats(self, profile: Profile) -> ProfileStats:
        raw: dict[bytes, bytes] = await self._r.hgetall(self._stats_key(profile))
        return ProfileStats(
            runs=int(raw.get(b"runs", 0)), consecutive_failures=int(raw.get(b"consecutive_failures", 0))
        )

    async def record(self, profile: Profile, *, ok: bool, error_class: str | None) -> str | None:
        """Count the run and recycle the profile when the policy says so. Call while holding the lease.
        Returns why it was recycled, or None."""
        runs, failures = (
            int(v) for v in await self._record(keys=[self._stats_key(profile)], args=["1" if ok else "0"])
        )
        reason = None
        if error_class == "Blocked":
            reason = "blocked"
        elif failures >= self.settings.recycle_after_failures:
            reason = f"{failures} failures in a row"
        elif runs >= self.settings.recycle_every_runs:
            reason = f"{runs} runs"
        if reason:
            await self.recycle(profile)
        return reason

    async def recycle(self, profile: Profile) -> Path | None:
        archived = await asyncio.to_thread(self.store.recycle, profile)
        await self.redis.delete(self._stats_key(profile))
        return archived


def describe(store: ProfileStore, profile: Profile) -> dict[str, Any]:
    info = store.info(profile)
    created = info.get("created_at")
    return {
        "profile": profile.label,
        "created_at": datetime.fromisoformat(created) if isinstance(created, str) else None,
    }
