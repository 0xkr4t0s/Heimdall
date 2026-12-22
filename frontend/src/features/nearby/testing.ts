import type {
  NearbyHit,
  NearbyOut,
  NearbyQuestion,
  NearbySource,
} from "@/api/gen/types.gen"
import { makeCase } from "@/test/msw"

// Builders for the tests of "What else was here?" (GEO-030).

export const makeHit = (over: Partial<NearbyHit> = {}): NearbyHit => ({
  id: "aircraft:508035",
  kind: "aircraft",
  source: "aircraft",
  title: "UR-UZC",
  lat: 46.5,
  lon: 30.75,
  distance_m: 1300,
  position_error_m: 150,
  position_basis: "between",
  in_place: "inside",
  from: "2026-12-21T10:03:00Z",
  to: "2026-12-21T10:09:00Z",
  time_error_s: 1,
  time_basis: "seen",
  in_window: "inside",
  nearest_at: "2026-12-21T10:06:00Z",
  visits: [{ from: "2026-12-21T10:03:00Z", to: "2026-12-21T10:09:00Z" }],
  case: null,
  job_id: null,
  run_id: null,
  result_id: null,
  entity_id: null,
  evidence_sha256: null,
  details: {
    icao24: "508035",
    registration: "UR-UZC",
    type_code: "A320",
    callsigns: ["AUI7"],
    alt_ft: 12000,
    military: false,
  },
  ...over,
})

export const NEWS_SHA = "ab".repeat(32)

/** A news report that a job of this case found. */
export const makeNews = (over: Partial<NearbyHit> = {}): NearbyHit =>
  makeHit({
    id: "conflict:gdelt:77",
    kind: "conflict_event",
    source: "geo_gdelt",
    title: "Military force, Odesa",
    distance_m: 3300,
    position_error_m: 10_000,
    position_basis: "named_place",
    in_place: "maybe",
    from: "2026-12-20T00:00:00Z",
    to: "2026-12-21T23:59:59Z",
    time_error_s: null,
    time_basis: "news_day",
    in_window: "maybe",
    nearest_at: null,
    visits: [],
    case: { id: makeCase().id, title: makeCase().title },
    job_id: "01K6JOB0000000000000000001",
    evidence_sha256: NEWS_SHA,
    details: {
      source: "gdelt",
      event_id: "77",
      date: "2026-12-21",
      event_type: "Military force",
      actors: ["RUSSIA"],
      place: "Odesa",
      url: "https://news.example/odesa",
      mentions: 4,
    },
    ...over,
  })

export const makeSource = (
  source: string,
  state: NearbySource["state"],
  over: Partial<NearbySource> = {}
): NearbySource => ({
  source,
  title: source,
  state,
  hits: 0,
  more: 0,
  too_vague: 0,
  message: null,
  run_id: null,
  ...over,
})

export const QUESTION: NearbyQuestion = {
  point: { lat: 46.49, lon: 30.76 },
  area: null,
  radius_m: 8000,
  from: "2026-12-21T06:00:00Z",
  to: "2026-12-21T12:00:00Z",
  together: {} as NearbyQuestion["together"],
}

export const makeAnswer = (over: Partial<NearbyOut> = {}): NearbyOut => ({
  question: QUESTION,
  sources: [],
  hits: [],
  meetings: [],
  meetings_note: null,
  job: null,
  computed_at: "2026-12-22T09:00:00Z",
  ...over,
})
