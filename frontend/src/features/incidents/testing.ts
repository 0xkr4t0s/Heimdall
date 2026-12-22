import type {
  ConfirmedLocation,
  IncidentMedia,
  IncidentOut,
} from "@/api/gen/types.gen"
import { makeEstimate, makeMedia } from "@/features/timeline/testing"
import { makeCase } from "@/test/msw"

// Builders for the incidents' tests.

export function makeLocation(
  overrides: Partial<ConfirmedLocation> = {}
): ConfirmedLocation {
  return {
    entity_id: "geo-1",
    name: "North quay",
    latitude: 51.9,
    longitude: 4.4,
    accuracy_m: 40,
    method: "manual",
    confirmed_at: "2026-10-07T10:00:00",
    investigation_id: "01K6INV0000000000000000001",
    evidence_sha256: null,
    subject_sha256: "a".repeat(64),
    ...overrides,
  }
}

/** The media item `id` (one hex digit), made by `latest`. */
export function makeItem(
  id: string,
  name: string,
  latest: string,
  overrides: Partial<IncidentMedia> = {}
): IncidentMedia {
  const best = makeEstimate(null, latest)
  return {
    media: makeMedia({
      sha256: id.repeat(64),
      media_kind: "image",
      mime: "image/jpeg",
      name,
      best,
      firm: best,
    }),
    locations: [],
    apart_from: [],
    ...overrides,
  }
}

export function makeIncident(
  overrides: Partial<IncidentOut> = {}
): IncidentOut {
  return {
    case_id: makeCase().id,
    entity_id: "hd-u-fire",
    schema: "Event",
    name: "Terminal fire",
    summary: [],
    start_date: [],
    end_date: [],
    date: [],
    location: [],
    media: [],
    other_documents: [],
    together: null,
    spread_m: null,
    computed_at: "2026-10-08T00:00:00Z",
    ...overrides,
  }
}
