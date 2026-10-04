"""The browser worker's side of a browser run: lease a profile, open a session, and afterwards close
it, apply the recycle policy (04 §5.1) and release the lease."""

from __future__ import annotations

from dataclasses import dataclass

from redis.asyncio import Redis

from heimdall.browser import liveview
from heimdall.browser.profiles import Profile, ProfilePool, ProfileStore
from heimdall.browser.session import PlaywrightSession, open_session
from heimdall.core.config import Settings
from heimdall.core.egress import ResolvedRoute
from heimdall.core.logging import get_logger

log = get_logger(module="browser")

# A lease outlives the longest possible run: its active time plus hand-off waits (10 min each).
LEASE_SLACK_S = 2 * 600 + 120


@dataclass
class BrowserLease:
    profile: Profile
    session: PlaywrightSession
    holder: str


class BrowserRuntime:
    def __init__(self, settings: Settings, redis: Redis) -> None:
        self.settings = settings.browser
        self.redis = redis
        self._host: str | None = settings.browser.live_view_host
        store = ProfileStore(
            settings.browser.profiles_dir, archive_keep_days=settings.browser.archive_keep_days
        )
        self.pool = ProfilePool(store, redis, settings.browser)

    async def start(
        self, *, source_key: str, min_profiles: int, route: ResolvedRoute, run_id: str, run_s: float
    ) -> BrowserLease:
        profile = await self.pool.lease(
            source_key, min_profiles=min_profiles, holder=run_id, ttl_s=run_s + LEASE_SLACK_S
        )
        try:
            session = await open_session(profile, route, self.settings)
        except BaseException:
            await self.pool.release(profile, run_id)
            raise
        if self._host is None:
            self._host = liveview.own_host()
        address = liveview.LiveViewAddress(self._host, self.settings.vnc_port, profile.label)
        await liveview.register(self.redis, run_id, address, ttl_s=run_s + LEASE_SLACK_S)
        log.info("browser.started", run_id=run_id, profile=profile.label, route=route.label)
        return BrowserLease(profile, session, run_id)

    async def finish(
        self, lease: BrowserLease, *, ok: bool, error_class: str | None, record: bool = True
    ) -> None:
        try:
            await liveview.forget(self.redis, lease.holder)
            await lease.session.close()
            reason = await self.pool.record(lease.profile, ok=ok, error_class=error_class) if record else None
            if reason:
                log.info("browser.profile_recycled", profile=lease.profile.label, reason=reason)
        finally:
            await self.pool.release(lease.profile, lease.holder)
