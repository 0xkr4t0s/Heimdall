// Reverse search workspace (MV-001/006/009): pure helpers over job runs and results, unit-tested.
import type {
  AdapterOut,
  EvidenceOut,
  FusedGroup,
  JobOut,
  ResultOut,
  RunOut,
  ScoreBreakdown,
} from "@/api/gen/types.gen"
import { readPreference, writePreference } from "@/lib/preferences"

/** Engines are the reverse-image adapters (MV-003); each can be switched on or off independently. */
export const ENGINE_PREFIX = "revimg_"
export const KEYFRAMES = "media_keyframes"
export const CROP = "media_crop"
export const CAPTURE = "capture_page"
/** Fetches result thumbnails into the case (M1.9); not an engine. */
export const THUMBS = "media_thumbs"
/** The server's cap on runs in one job (adapters times frames). */
export const MAX_RUNS = 100
export const MAX_RESULTS = 50

export function isEngine(name: string): boolean {
  return name.startsWith(ENGINE_PREFIX)
}

export function isSearchJob(job: JobOut): boolean {
  return job.runs.some((r) => isEngine(r.adapter))
}

export function isKeyframesJob(job: JobOut): boolean {
  return job.runs.some((r) => r.adapter === KEYFRAMES)
}

/** A query image: a keyframe of a video, a crop, or an image of the case. */
export type Frame = {
  sha256: string
  timestampS?: number | null
  width?: number | null
  height?: number | null
  /** The frame or image a crop was cut from. */
  cropOf?: string | null
  /** An uploaded image's file name. */
  name?: string | null
}

/** A query image described from its evidence record (keyframe, crop or upload). */
export function frameFromEvidence(item: EvidenceOut): Frame {
  const t = item.transform ?? {}
  return {
    sha256: item.sha256,
    timestampS:
      t.op === "keyframe" && typeof t.timestamp_s === "number"
        ? t.timestamp_s
        : null,
    cropOf: t.op === "crop" ? item.derived_from_sha256 : null,
    name: item.original_name,
  }
}

type Keyframe = {
  sha256: string
  timestamp_s: number
  width: number
  height: number
}

/** Keyframe results of a media_keyframes job, in video order. */
export function keyframesOf(results: ResultOut[]): Frame[] {
  return results
    .filter((r) => r.kind === "Keyframe")
    .map((r) => {
      const k = r.payload as Keyframe
      return {
        sha256: k.sha256,
        timestampS: k.timestamp_s,
        width: k.width,
        height: k.height,
      }
    })
    .sort((a, b) => (a.timestampS ?? 0) - (b.timestampS ?? 0))
}

/** "1:05.2" for a position in the source video. */
export function timecode(seconds: number): string {
  const m = Math.floor(seconds / 60)
  const s = seconds - m * 60
  return `${m}:${s.toFixed(1).padStart(4, "0")}`
}

export function frameLabel(frame: Frame, frames: Frame[]): string {
  if (frame.cropOf) {
    const source = frames.find((f) => f.sha256 === frame.cropOf)
    return source ? `Crop of ${frameLabel(source, frames)}` : "Crop"
  }
  if (frame.timestampS != null) return timecode(frame.timestampS)
  if (frame.name) return frame.name
  const index = frames.findIndex((f) => f.sha256 === frame.sha256)
  return `Image ${index + 1}`
}

export function evidenceUrl(sha256: string, caseId: string): string {
  return `/api/evidence/${sha256}/content?case_id=${encodeURIComponent(caseId)}`
}

// ---- engines ----

const OFF_KEY = "reverse-search:engines-off"

/** Engines the operator switched off for their searches, remembered per browser. */
export function readEnginesOff(): string[] {
  try {
    const raw = JSON.parse(readPreference(OFF_KEY) ?? "[]") as unknown
    return Array.isArray(raw) ? raw.filter((x) => typeof x === "string") : []
  } catch {
    return []
  }
}

export function writeEnginesOff(names: string[]): void {
  writePreference(OFF_KEY, JSON.stringify(names))
}

export function enginesOf(adapters: AdapterOut[]): AdapterOut[] {
  return adapters
    .filter((a) => isEngine(a.name))
    .sort((a, b) => a.title.localeCompare(b.title))
}

/** How many frames one search can take with this many engines. */
export function maxFrames(engines: number): number {
  return Math.min(50, Math.floor(MAX_RUNS / Math.max(1, engines)))
}

// ---- results ----

/** One reverse-image hit (backend `heimdall.fusion.hits.RevImgHit`). */
export type Hit = {
  engine: string
  frame_sha256: string
  rank: number
  page_url: string
  canonical_url: string
  page_title?: string | null
  site_name?: string | null
  image_url?: string | null
  thumb_url?: string | null
  match_type: "exact" | "visually_similar" | "entity" | "unknown"
  first_seen?: string | null
  width?: number | null
  height?: number | null
}

export type HitRow = Hit & { id: string; runId: string; adapter: string }

export function hitsOf(results: ResultOut[], runs: RunOut[]): HitRow[] {
  const adapterOf = new Map(runs.map((r) => [r.id, r.adapter]))
  return results
    .filter((r) => r.kind === "RevImgHit")
    .map((r) => ({
      ...(r.payload as Hit),
      id: r.id,
      runId: r.run_id,
      adapter: adapterOf.get(r.run_id) ?? "",
    }))
}

/** A result thumbnail from the case's copy: the browser never contacts the engine's CDN (06 §5). */
export function thumbUrl(caseId: string, url: string): string {
  return `/api/thumbs?case_id=${encodeURIComponent(caseId)}&url=${encodeURIComponent(url)}`
}

/** Thumbnail URLs the case holds a copy of: fetched by this job, or by an earlier search. */
export function cachedThumbs(
  results: ResultOut[],
  groups: FusedGroup[]
): Set<string> {
  const out = new Set<string>()
  for (const r of results) {
    const url = (r.payload as { url?: unknown }).url
    if (r.kind === "Thumbnail" && typeof url === "string") out.add(url)
  }
  for (const g of groups)
    if (g.thumb_sha256 && g.thumb_url) out.add(g.thumb_url)
  return out
}

function points(n: number): string {
  return Number.isInteger(n) ? String(n) : n.toFixed(1)
}

/** The MV-005 score as its parts, e.g. ["4 for 2 engines", "3 for 3 frames", "2 exact match"]. */
export function scoreParts(score: ScoreBreakdown): string[] {
  const parts = [
    `${points(score.engine_points)} for ${score.engines === 1 ? "1 engine" : `${score.engines} engines`}`,
    `${points(score.frame_points)} for ${score.frames === 1 ? "1 frame" : `${score.frames} frames`}`,
  ]
  if (score.exact) parts.push(`${points(score.exact_points)} exact match`)
  return parts
}

/** Groups that include this engine and this frame (null: any). */
export function filterGroups(
  groups: FusedGroup[],
  engine: string | null,
  frame: string | null
): FusedGroup[] {
  return groups.filter(
    (g) =>
      (engine === null ||
        g.hits.some((h) => engineAdapter(h.engine) === engine)) &&
      (frame === null || g.frames.includes(frame))
  )
}

/** The adapter of an engine name in a hit, e.g. "yandex" → "revimg_yandex". */
export function engineAdapter(engine: string): string {
  return `${ENGINE_PREFIX}${engine}`
}

export function domainOf(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "")
  } catch {
    return url
  }
}

export const MATCH_LABEL: Record<Hit["match_type"], string> = {
  exact: "Exact match",
  visually_similar: "Similar image",
  entity: "Same subject",
  unknown: "Match",
}

/** The image each run of a search job searched for. */
export function frameOfRun(run: RunOut): string | null {
  const sha = run.input.image_sha256
  return typeof sha === "string" ? sha : null
}

/** Query images of a search job, in the order they were submitted. */
export function searchedFrames(job: JobOut): string[] {
  const out: string[] = []
  for (const run of job.runs) {
    const sha = frameOfRun(run)
    if (sha && !out.includes(sha)) out.push(sha)
  }
  return out
}

/** Engines of a search job, in the order they were submitted. */
export function searchedEngines(job: JobOut): string[] {
  return [
    ...new Set(
      job.runs.filter((r) => isEngine(r.adapter)).map((r) => r.adapter)
    ),
  ]
}

const SHA256 = /^[0-9a-f]{64}$/

/** SHA-256 values from a URL search param; anything else is dropped. */
export function shaList(value: unknown): string[] {
  const items = Array.isArray(value) ? value : value ? [value] : []
  return [
    ...new Set(
      items.filter((v): v is string => typeof v === "string" && SHA256.test(v))
    ),
  ]
}
