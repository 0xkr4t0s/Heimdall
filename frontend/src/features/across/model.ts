import type {
  Across,
  AcrossCase,
  AcrossEdge,
  AcrossEntity,
  AcrossLink,
  AcrossProperty,
  AcrossStatement,
  ExploreItem,
  ExploreVocabulary,
} from "@/api/gen/types.gen"
import { propLabel, schemaLabel } from "@/features/graph/model"
import { formatDate, formatTime } from "@/lib/format"

// GRAPH-013: what the page for one thing across cases shows, worked out from GET …/across.

// --- the date ---------------------------------------------------------------------------------

const DAY = /^\d{4}-\d{2}-\d{2}$/
const TIME = /^\d{4}-\d{2}-\d{2}T[\d:.]+(Z|[+-]\d{2}:\d{2})$/

/** The date an address looks back to, if it is one. */
export function readAt(value: unknown): string | undefined {
  if (typeof value !== "string" || !(DAY.test(value) || TIME.test(value)))
    return undefined
  const time = Date.parse(value)
  if (Number.isNaN(time)) return undefined
  // 31 February parses as a day in March.
  return !DAY.test(value) || new Date(time).toISOString().startsWith(value)
    ? value
    : undefined
}

export const today = (now = new Date()): string =>
  now.toISOString().slice(0, 10)

/** "20 Dec 2026" for a day, which the API reads in UTC; a time as times are shown. */
export const atText = (at: string): string =>
  DAY.test(at) ? formatDate(at) : formatTime(at).text

// --- names ------------------------------------------------------------------------------------

export const captionOf = (e: { caption: string; schema: string }): string =>
  e.caption || schemaLabel(e.schema)

export const WHY: Record<AcrossLink["why"], string> = {
  stated: "you said so",
  identifier: "same identifier",
  email: "same email",
}

/** Why each entity but the one asked for is on the page, in words. */
export function reasons(page: Across): Map<string, string> {
  const names = new Map(page.entities.map((e) => [e.id, e]))
  const out = new Map<string, string>()
  for (const e of page.entities) {
    if (e.id === page.entity?.id) continue
    const links = page.links.filter((l) => l.a === e.id || l.b === e.id)
    const straight = links.filter(
      (l) => l.a === page.entity?.id || l.b === page.entity?.id
    )
    if (straight.length) {
      out.set(e.id, straight.map((l) => WHY[l.why]).join(", "))
      continue
    }
    // Reached by way of another case: say which.
    const link = links[0]
    const by = link && names.get(link.a === e.id ? link.b : link.a)
    if (link && by)
      out.set(e.id, `${WHY[link.why]} as the one in ${by.case.title}`)
  }
  return out
}

/** How many cases know it. */
export const caseCount = (page: Across): number =>
  new Set(page.entities.map((e) => e.case.id)).size

/** The cases on the page by id. */
export const casesOf = (page: Across): Map<string, AcrossCase> =>
  new Map(page.entities.map((e) => [e.case.id, e.case]))

// --- values -----------------------------------------------------------------------------------

export type Saying = {
  entityId: string
  caseId: string
  sources: string[]
  /** The earliest. */
  since: string
  /** The best of them, from 0 to 1. */
  confidence: number
  evidence: string[]
  /** Set when every statement was taken back after the date shown. */
  retractedAt: string | null
}

/** Who says a value, one line for each entity that has it. */
export function sayings(said: AcrossStatement[]): Saying[] {
  const by = new Map<string, AcrossStatement[]>()
  for (const s of said) by.set(s.entity_id, [...(by.get(s.entity_id) ?? []), s])
  return [...by].map(([entityId, all]) => {
    const retracted = all.map((s) => s.retracted_at)
    return {
      entityId,
      caseId: all[0].case_id,
      sources: [...new Set(all.map((s) => s.source))],
      since: all.reduce(
        (min, s) =>
          Date.parse(s.known_since) < Date.parse(min) ? s.known_since : min,
        all[0].known_since
      ),
      confidence: Math.max(...all.map((s) => s.confidence)),
      evidence: [...new Set(all.flatMap((s) => s.evidence_sha256 ?? []))],
      retractedAt: retracted.every((r) => r !== null)
        ? retracted.reduce((max, r) =>
            Date.parse(r!) > Date.parse(max!) ? r : max
          )
        : null,
    }
  })
}

/**
 * The properties to list as values: those that disagree first. What names another entity is a link,
 * and is left out where the links have it.
 */
export function valuesOf(page: Across): AcrossProperty[] {
  const linked = new Set(
    page.linked.flatMap((e) => (e.prop ? [`${e.prop}>${e.target.id}`] : []))
  )
  return page.properties
    .map((p) => {
      const values = p.values.filter(
        (v) => !v.entity || !linked.has(`${p.name}>${v.entity.id}`)
      )
      return {
        ...p,
        values,
        total: p.total - (p.values.length - values.length),
      }
    })
    .filter((p) => p.values.length > 0)
    .sort((a, b) => Number(b.disagree) - Number(a.disagree))
}

// --- links ------------------------------------------------------------------------------------

export type LinkRow = {
  key: string
  other: AcrossEntity
  sources: string[]
  evidence: string[]
  /** The case that says it; a link never leaves one. */
  case: AcrossCase
}
export type LinkGroup = { label: string; rows: LinkRow[] }

export const edgeId = (e: AcrossEdge): string =>
  [e.source.id, e.target.id, e.relation?.id ?? e.prop ?? e.schema].join(">")

/** What stands at the other end of a link, and what it is to this thing. */
export function linkOf(
  edge: AcrossEdge,
  self: ReadonlySet<string>,
  vocabulary: ExploreVocabulary | undefined
): { label: string; row: LinkRow } {
  const out = self.has(edge.source.id)
  const other = out ? edge.target : edge.source
  let label: string
  if (edge.relation) {
    const ends = vocabulary?.types.find((t) => t.name === edge.schema)?.link
    const end = ends && (out ? ends.to : ends.from)
    label =
      schemaLabel(edge.schema) +
      (edge.directed && end ? ` (${propLabel(end).toLowerCase()})` : "")
  } else {
    const prop = propLabel(edge.prop ?? edge.schema)
    label = out
      ? prop
      : `${schemaLabel(edge.source.schema)} (this is its ${prop.toLowerCase()})`
  }
  return {
    label,
    row: {
      key: edgeId(edge),
      other,
      sources: edge.sources,
      evidence: edge.evidence,
      case: other.case,
    },
  }
}

/** Its links, by what the other end is to it. */
export function linkGroups(
  edges: AcrossEdge[],
  self: ReadonlySet<string>,
  vocabulary: ExploreVocabulary | undefined
): LinkGroup[] {
  const groups = new Map<string, LinkRow[]>()
  for (const edge of edges) {
    const { label, row } = linkOf(edge, self, vocabulary)
    groups.set(label, [...(groups.get(label) ?? []), row])
  }
  return [...groups]
    .map(([label, rows]) => ({
      label,
      rows: rows.sort(
        (a, b) =>
          captionOf(a.other).localeCompare(captionOf(b.other)) ||
          a.case.title.localeCompare(b.case.title)
      ),
    }))
    .sort((a, b) => a.label.localeCompare(b.label))
}

/** The thing and all it is linked to: where to look for its media and places. */
export function around(page: Across): string[] {
  return [
    ...new Set([
      ...page.entities.map((e) => e.id),
      ...page.linked.flatMap((e) => [e.source.id, e.target.id]),
    ]),
  ]
}

// --- files ------------------------------------------------------------------------------------

export type FileRef = {
  sha256: string
  caseId: string
  /** What it has to do with the thing. */
  why: string
}

/** Files that a case holds about it: what it or a linked entity stands for, then what is cited. */
export function filesOf(page: Across, holders: ExploreItem[]): FileRef[] {
  const self = new Set(page.entities.map((e) => e.id))
  const files = new Map<string, FileRef>()
  const add = (sha256: string, caseId: string, why: string) => {
    const key = `${caseId}:${sha256}`
    if (/^[0-9a-f]{64}$/.test(sha256) && !files.has(key))
      files.set(key, { sha256, caseId, why })
  }
  const mine = page.properties.find((p) => p.name === "contentHash")
  for (const v of mine?.values ?? [])
    for (const s of v.said) add(v.value, s.case_id, "This file")
  for (const h of holders)
    if (!self.has(h.id))
      for (const v of h.values.contentHash?.values ?? [])
        add(v.value, h.case.id, `Linked: ${captionOf(h)}`)
  for (const p of page.properties)
    for (const v of p.values)
      for (const s of v.said)
        if (s.evidence_sha256)
          add(
            s.evidence_sha256,
            s.case_id,
            `Source of ${p.label.toLowerCase()}`
          )
  for (const e of page.linked)
    for (const sha of e.evidence) add(sha, e.source.case.id, "Source of a link")
  return [...files.values()]
}
