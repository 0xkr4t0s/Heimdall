// Checking a location (UI-008, docs/13-geolocation.md §11.3): pure helpers over what the operator
// marks on the check screen. Unit-tested; nothing here touches the DOM or the network.
import type {
  CandidateView,
  CheckMarkIn,
  CheckMarkView,
  ClueView,
  EvidenceOut,
  StepView,
} from "@/api/gen/types.gen"
import {
  centreOf,
  clueName,
  formatDistance,
  framesOf,
  isBbox,
  sameSource,
  VERDICT_LABEL,
  VERDICTS,
  type Bbox,
  type LngLat,
  type ReferencePicture,
  type Verdict,
} from "./model"

export { VERDICT_LABEL, VERDICTS, type Verdict }

export type Mark = {
  verdict: Verdict
  /** The picture it was compared with when it was marked; null: none was shown. */
  against: string | null
}

/** What the operator has done on one place so far. */
export type PlaceCheck = {
  /** By clue id. */
  marks: Record<string, Mark>
  /** The picture it is compared with; null: none, undefined: not chosen, so the first on offer. */
  reference?: string | null
  /** Regions drawn for this check, by the clue's id and the picture's hash. Without one, the clue's
   * own box counts in the picture it was read from. */
  regions: Record<string, Record<string, Bbox>>
  /** As typed; undefined: the candidate's own radius. */
  accuracy?: string
  note: string
}

export const NOTHING_CHECKED: PlaceCheck = {
  marks: {},
  regions: {},
  note: "",
}

/** What was saved of a check, with what this tab holds beside it. */
export function savedCheck(
  place: PlaceCheck,
  saved: CheckMarkView[]
): PlaceCheck {
  const marks: PlaceCheck["marks"] = {}
  const regions: PlaceCheck["regions"] = {}
  for (const m of saved) {
    if (m.verdict)
      marks[m.clue_id] = { verdict: m.verdict, against: m.reference_sha256 }
    regions[m.clue_id] = m.regions as Record<string, Bbox>
  }
  // Going on with a check goes on with the picture that was compared last.
  const last = saved
    .filter((m) => m.verdict || m.reference_sha256)
    .sort((a, b) => Date.parse(a.updated_at) - Date.parse(b.updated_at))
    .at(-1)
  const reference =
    place.reference === undefined ? last?.reference_sha256 : place.reference
  return { ...place, marks, regions, reference }
}

/** All there is to save of one clue. */
export function toSave(place: PlaceCheck, clueId: string): CheckMarkIn {
  const mark = place.marks[clueId]
  const regions = place.regions[clueId] ?? {}
  const drawnOn =
    place.reference && regions[place.reference] ? place.reference : null
  return {
    verdict: mark?.verdict ?? null,
    reference_sha256: mark ? mark.against : drawnOn,
    regions,
  }
}

/**
 * The clues a place is judged on: every one it rests on or that speaks against it, except those the
 * operator rejected. In the investigation's order, so that which side a clue is on doesn't show
 * before the reasoning is opened.
 */
export function placeClues(c: CandidateView, clues: ClueView[]): ClueView[] {
  const ids = new Set([...c.supports, ...c.contradicts])
  return clues.filter((x) => ids.has(x.id) && x.status !== "rejected")
}

/** The next clue without a mark after `from`, going round once; null when all are marked. */
export function nextUnmarked(
  clues: ClueView[],
  marks: PlaceCheck["marks"],
  from: string | null
): string | null {
  const at = clues.findIndex((c) => c.id === from)
  const order = [...clues.slice(at + 1), ...clues.slice(0, at + 1)]
  return order.find((c) => !marks[c.id])?.id ?? null
}

/** "2 same, 0 different, 1 can't tell". */
export function tally(clues: ClueView[], marks: PlaceCheck["marks"]): string {
  return VERDICTS.map((v) => {
    const n = clues.filter((c) => marks[c.id]?.verdict === v).length
    return `${n} ${VERDICT_LABEL[v].toLowerCase()}`
  }).join(", ")
}

/** What a decision's note may hold (the API's limit), and the operator's own share of it. */
const NOTE_LIMIT = 2_000
export const OWN_NOTE_LIMIT = 800

const clip = (text: string, max: number) =>
  text.length <= max ? text : `${text.slice(0, max - 1).trimEnd()}…`

/**
 * Why a place was ruled out: the operator's words and the marks, as one text that the agent reads in
 * the trail. No mark is ever left out: names get shorter, and at last a clue is its number on the
 * screen.
 */
export function rejectReason(
  own: string,
  clues: ClueView[],
  marks: PlaceCheck["marks"],
  reference: string | null,
  nameOf: (sha256: string) => string | undefined
): string {
  const lines = (name: (c: ClueView, i: number) => string) =>
    VERDICTS.flatMap((v) => {
      const names = clues.flatMap((c, i) =>
        marks[c.id]?.verdict === v ? [name(c, i)] : []
      )
      return names.length ? [`${VERDICT_LABEL[v]}: ${names.join("; ")}.`] : []
    }).join(" ")
  const against = (c: ClueView) => {
    const was = marks[c.id].against
    if (was === reference) return ""
    return was
      ? ` (compared with ${clip(nameOf(was) ?? "another picture", 40)})`
      : " (without a picture)"
  }
  const said = own && !/[.!?…]$/.test(own) ? `${own}.` : own
  const room = NOTE_LIMIT - (said ? said.length + 1 : 0)
  const forms = [500, 80, 40, 20].map((max) =>
    lines((c) => clip(clueName(c), max).replace(/\.$/, "") + against(c))
  )
  const checked =
    forms.find((f) => f.length <= room) ??
    `Clues by their number on the check screen. ${lines((_, i) => String(i + 1))}`
  return [said, checked].filter(Boolean).join(" ")
}

const union = (boxes: Bbox[]): Bbox | null =>
  boxes.length
    ? [
        Math.min(...boxes.map((b) => b[0])),
        Math.min(...boxes.map((b) => b[1])),
        Math.max(...boxes.map((b) => b[2])),
        Math.max(...boxes.map((b) => b[3])),
      ]
    : null

/** Where a clue is in `picture`, the one it was read from. */
export function subjectBox(
  clue: ClueView,
  place: PlaceCheck,
  picture: string | null
): Bbox | null {
  const drawn = picture ? place.regions[clue.id]?.[picture] : undefined
  return drawn ?? (isBbox(clue.bbox) ? clue.bbox : null)
}

/**
 * The one region per picture that the verification bundle cuts: around the clues that were marked on
 * both pictures, or, when none was, around all clues in the subject and the whole reference.
 */
export function comparedRegions(
  clues: ClueView[],
  place: PlaceCheck,
  subject: string,
  reference: string | null
): { subject: Bbox | null; reference: Bbox | null } {
  const located = clues.flatMap((c) => {
    const box = subjectBox(c, place, subject)
    // A clue read from a frame isn't in the subject itself.
    if (!box || (c.frame_sha256 && c.frame_sha256 !== subject)) return []
    const there = reference ? place.regions[c.id]?.[reference] : undefined
    return [{ box, there }]
  })
  const pairs = located.filter((l) => l.there)
  return {
    subject: union((pairs.length ? pairs : located).map((l) => l.box)),
    reference: union(pairs.map((l) => l.there!)),
  }
}

/**
 * The frame that stands for a video in the bundle: the one with the most clues marked on both
 * pictures, then with the most clues. Null when no clue was read on a frame that can be used: the
 * bundle takes only evidence that is still there and was cut from the video.
 */
export function comparedFrame(
  clues: ClueView[],
  place: PlaceCheck,
  reference: string | null,
  video: string,
  evidence: EvidenceOut[]
): string | null {
  const usable = framesOf(evidence, video)
  const score = new Map<string, number>()
  for (const c of clues) {
    if (!c.frame_sha256 || !usable.has(c.frame_sha256)) continue
    const paired = reference && place.regions[c.id]?.[reference]
    score.set(
      c.frame_sha256,
      (score.get(c.frame_sha256) ?? 0) + (paired ? clues.length + 1 : 1)
    )
  }
  const best = [...score].sort((a, b) => b[1] - a[1])[0]
  return best ? best[0] : null
}

export type Size = { width: number; height: number }

/** A close-up shows this much more than the region itself, so its edges can be seen. */
const CONTEXT = 1.25

/**
 * Where to put a picture behind a frame of the given aspect ratio so that the frame shows `box` whole
 * and as large as fits. In percent of the frame, for an absolutely positioned image.
 */
export function closeUp(
  box: Bbox | null,
  { width: W, height: H }: Size,
  aspect: number
): { left: number; top: number; width: number; height: number } {
  const [x0, y0, x1, y1] = box ?? [0, 0, 1, 1]
  let w = (x1 - x0) * W * (box ? CONTEXT : 1)
  let h = (y1 - y0) * H * (box ? CONTEXT : 1)
  if (w / h < aspect) w = h * aspect
  else h = w / aspect
  // Wider and higher than the picture: come closer until one side is filled.
  const fit = Math.min(1, Math.max(W / w, H / h))
  w *= fit
  h *= fit
  const start = (middle: number, span: number, full: number) =>
    span >= full
      ? (full - span) / 2
      : Math.min(full - span, Math.max(0, middle - span / 2))
  const x = start(((x0 + x1) / 2) * W, w, W)
  const y = start(((y0 + y1) / 2) * H, h, H)
  return {
    left: (-x / w) * 100,
    top: (-y / h) * 100,
    width: (W / w) * 100,
    height: (H / h) * 100,
  }
}

const EARTH_RADIUS_M = 6_371_008.8

export function distanceM([lon1, lat1]: LngLat, [lon2, lat2]: LngLat): number {
  const rad = Math.PI / 180
  const a =
    Math.sin(((lat2 - lat1) * rad) / 2) ** 2 +
    Math.cos(lat1 * rad) *
      Math.cos(lat2 * rad) *
      Math.sin(((lon2 - lon1) * rad) / 2) ** 2
  return 2 * EARTH_RADIUS_M * Math.asin(Math.min(1, Math.sqrt(a)))
}

/** A view this close to a place, or inside its own uncertainty, counts as taken there. */
const NEAR_M = 1_000

export type Offer = {
  sha256: string
  /** Unlike every other one's, so that a mark can say what it was made against. */
  name: string
  /** Taken somewhere else, by its own position: shown last and never picked by itself. */
  elsewhere: boolean
}

/**
 * The reference pictures for one place: those taken there first, then those that don't say where,
 * then views of other places. Pictures of the same name are numbered.
 */
export function offersFor(
  candidate: CandidateView,
  pictures: ReferencePicture[],
  taken: ReadonlyMap<string, LngLat>
): Offer[] {
  const centre = centreOf(candidate.geom)
  const isArea = (candidate.geom as { type?: string }).type !== "Point"
  const near = Math.max(candidate.radius_m ?? 0, NEAR_M)
  const rows = pictures.map((p) => {
    const at = taken.get(p.sha256)
    // An area has no single place to measure from.
    const away = at && centre && !isArea ? distanceM(centre, at) : null
    return {
      sha256: p.sha256,
      name:
        away === null
          ? p.from
          : `${p.from}, ${formatDistance(Math.max(1, away))} away`,
      order: away === null ? 1 : away <= near ? 0 : 2,
      away: away ?? 0,
    }
  })
  rows.sort((a, b) => a.order - b.order || a.away - b.away)
  const total = new Map<string, number>()
  for (const r of rows) total.set(r.name, (total.get(r.name) ?? 0) + 1)
  const used = new Map<string, number>()
  return rows.map(({ sha256, name, order }) => {
    const n = (used.get(name) ?? 0) + 1
    used.set(name, n)
    return {
      sha256,
      name: total.get(name)! > 1 ? `${name} (${n})` : name,
      elsewhere: order === 2,
    }
  })
}

/** What a place can be compared with: the tools' pictures first, then the case's other images.
 * Never the subject itself or a file made from it. */
export function referenceChoices(
  tools: ReferencePicture[],
  evidence: EvidenceOut[],
  subject: string,
  sourceTitle: (source: string) => string
): ReferencePicture[] {
  const same = sameSource(evidence, subject)
  const offered = tools.filter((t) => !same.has(t.sha256))
  const seen = new Set([...same, ...offered.map((t) => t.sha256)])
  const others = evidence.flatMap((e) => {
    const made = (e.transform as { tool?: unknown } | null)?.tool
    // Parts of an earlier bundle are not something a place can be checked against.
    if (
      seen.has(e.sha256) ||
      !e.mime.startsWith("image/") ||
      made === "heimdall-geoint"
    )
      return []
    seen.add(e.sha256)
    return [
      {
        sha256: e.sha256,
        mime: e.mime,
        from:
          e.original_name ||
          (e.adapter ? sourceTitle(e.adapter) : "Case evidence"),
      },
    ]
  })
  return [...offered, ...others]
}

/** The newest challenge of a place that went through (13 §4.5). */
export function challengeOf(
  candidate: CandidateView,
  steps: StepView[]
): StepView | null {
  return (
    steps.findLast(
      ({ kind, payload: p }) =>
        kind === "runtime" &&
        p.event === "challenge" &&
        p.candidate_id === candidate.id &&
        !p.error
    ) ?? null
  )
}
