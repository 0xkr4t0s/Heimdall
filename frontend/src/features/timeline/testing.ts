import type {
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
