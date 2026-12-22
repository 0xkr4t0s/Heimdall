import type {
  CopiesOut,
  CopyAccount,
  CopyDate,
  MediaCopy,
  MediaTimeline,
  TimeClaim,
  TimeEstimate,
} from "@/api/gen/types.gen"

// Builders for the timeline's tests.

export function makeClaim(overrides: Partial<TimeClaim> = {}): TimeClaim {
  return {
    id: "upload:r1",
    kind: "upload",
    relation: "before",
    trust: "medium",
    reason: "The platform's own record of the post.",
    source: "Twitter",
    stated: "2026-10-03T10:00:00Z",
    zone: "explicit",
    windows: [{ start: null, end: "2026-10-03T10:00:00Z" }],
    used: true,
    conflicts_with: [],
    evidence_sha256: null,
    evidence_deleted: false,
    url: null,
    adapter: null,
    run_id: null,
    job_id: null,
    investigation_id: null,
    clue_id: null,
    ...overrides,
  }
}

export function makeEstimate(
  earliest: string | null,
  latest: string | null,
  overrides: Partial<TimeEstimate> = {}
): TimeEstimate {
  return {
    earliest,
    latest,
    windows: [{ start: earliest, end: latest }],
    trust: "medium",
    basis: [],
    ...overrides,
  }
}

export function makeMedia(
  overrides: Partial<MediaTimeline> = {}
): MediaTimeline {
  const best = overrides.best ?? makeEstimate(null, "2026-10-03T10:00:00Z")
  return {
    sha256: "a".repeat(64),
    media_kind: "video",
    mime: "video/mp4",
    name: "harbour.mp4",
    source_url: null,
    best,
    firm: best,
    claims: [makeClaim()],
    ...overrides,
  }
}

const ORIGIN = {
  result_id: "r1",
  adapter: "media_ingest",
  run_id: "01K6RUN0000000000000000001",
  job_id: "01K6JOB0000000000000000001",
  evidence_sha256: null,
  evidence_deleted: false,
}

export function makeCopyDate(overrides: Partial<CopyDate> = {}): CopyDate {
  return {
    kind: "platform",
    verified: true,
    stated: "2026-10-03T10:00:00Z",
    from: "2026-10-03T10:00:00Z",
    until: "2026-10-03T10:00:00Z",
    ...ORIGIN,
    ...overrides,
  }
}

export function makeAccount(overrides: Partial<CopyAccount> = {}): CopyAccount {
  return {
    service: "Twitter",
    username: "source",
    name: null,
    url: "https://x.com/source",
    confirmed: true,
    ...ORIGIN,
    entity_id: null,
    linked: false,
    ...overrides,
  }
}

export function makeCopy(overrides: Partial<MediaCopy> = {}): MediaCopy {
  return {
    key: "twitter:1",
    url: "https://x.com/source/status/1",
    title: "Fire at the harbour",
    domain: "x.com",
    thumb_url: null,
    match: "exact",
    engines: ["google_lens"],
    media_sha256: null,
    dates: [makeCopyDate()],
    account: makeAccount(),
    may_be_earlier: false,
    ...overrides,
  }
}

export function makeCopies(copies: MediaCopy[] = []): CopiesOut {
  return {
    case_id: "01K6CASE000000000000000001",
    sha256: "a".repeat(64),
    copies,
    first: copies.find((c) => c.dates[0]?.verified)?.key ?? null,
    first_account:
      copies.find((c) => c.account && c.dates[0]?.verified)?.key ?? null,
    computed_at: "2026-10-06T00:00:00Z",
  }
}
