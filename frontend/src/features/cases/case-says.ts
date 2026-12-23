// "What this case says so far" (UI-013): what the operator checked, and what nobody has yet, each in
// one line with its source. Nothing is stored: the lines are read from the graph, the proposals and
// the investigations each time. Pure helpers, unit-tested.
import { queryOptions } from "@tanstack/react-query"

import { explore } from "@/api/gen/sdk.gen"
import type {
  CandidateView,
  EvidenceOut,
  ExploreItem,
  ExploreTest,
  ExploreValue,
  GeointState,
  ProposalOut,
} from "@/api/gen/types.gen"
import { candidateName, sortCandidates } from "@/features/geolocate/model"
import { schemaLabel } from "@/features/graph/model"
import { count, listed } from "@/features/inbox/model"
import { shortHash } from "@/lib/format"

/** Lines of one kind that show before "more". */
export const SHOWN = 5

/** The two ends of the links a model proposes (`ai_extract`, `SCHEMATA`), in the order they are read. */
const ENDS: Record<string, [string, string]> = {
  Ownership: ["owner", "asset"],
  Employment: ["employee", "employer"],
  Membership: ["member", "organization"],
  Directorship: ["director", "organization"],
  Family: ["person", "relative"],
  Associate: ["person", "associate"],
  UnknownLink: ["subject", "object"],
}

const PLACE = "HdGeolocation"
const PLACE_COLUMNS = ["name", "subject", "investigation"]
/** What tells one thing from another, after its name. */
const FACTS = [
  "position",
  "username",
  "email",
  "phone",
  "address",
  "birthDate",
  "nationality",
  "country",
  "website",
]
const THING_COLUMNS = ["name", ...FACTS]
const LINK_COLUMNS = [...new Set(["role", ...Object.values(ENDS).flat()])]

const isPlace: ExploreTest = { type: { is: [PLACE], exact: true } }
/** What a model says is only in the graph once the operator accepted it. */
const accepted: ExploreTest = { value: { sources: ["ai"] } }

/** For the Explorer: every accepted finding, as the overview lists them. */
export const ACCEPTED: ExploreTest[] = [accepted]

const READS = {
  places: { where: [isPlace, { mark: ["checked"] }], columns: PLACE_COLUMNS },
  things: { where: ACCEPTED, columns: THING_COLUMNS },
  links: { of: "links", where: ACCEPTED, columns: LINK_COLUMNS },
} satisfies Record<
  string,
  { of?: "links"; where: ExploreTest[]; columns: string[] }
>

/** What the operator checked, newest first. The key is found by whatever refreshes the graph. */
export function checkedOptions(caseId: string, kind: keyof typeof READS) {
  const { where, columns, ...of } = READS[kind]
  return queryOptions({
    queryKey: [{ _id: "explore", checked: kind, caseId }] as const,
    queryFn: async ({ signal }) =>
      (
        await explore({
          body: {
            set: { find: { ...of, where: [{ case: [caseId] }, ...where] } },
            columns,
            limit: SHOWN,
          },
          signal,
          throwOnError: true,
        })
      ).data,
  })
}

const valuesOf = (item: ExploreItem, prop: string): ExploreValue[] =>
  item.values[prop]?.values ?? []

const text = (v: ExploreValue | undefined) =>
  v && (v.entity ? v.entity.caption || schemaLabel(v.entity.schema) : v.value)

/** The first evidence that what the line says cites. */
function cited(values: ExploreValue[]): string | null {
  return values.flatMap((v) => v.evidence)[0] ?? null
}

export type Checked = {
  text: string
  /** The file it was read from; null when it cites none. */
  sha256: string | null
}

export function placeLine(item: ExploreItem): Checked & {
  investigationId: string | null
} {
  const subject = text(valuesOf(item, "subject")[0])
  const name = item.caption || schemaLabel(item.schema)
  return {
    text: subject ? `${subject} was taken at ${name}` : name,
    sha256: cited(valuesOf(item, "name")),
    investigationId: valuesOf(item, "investigation")[0]?.value ?? null,
  }
}

/** The test above asks for `ai`; the answer names the tool that said it, as in `ai_extract`. */
const byModel = (v: ExploreValue) => v.sources.some((s) => /^ai(_|$)/.test(s))

/** A thing by its name and what was accepted about it, or a link by its two ends. */
export function findingLine(item: ExploreItem): Checked {
  const kind = schemaLabel(item.schema)
  const ends = ENDS[item.schema]
  if (ends) {
    const values = ends.flatMap((prop) => valuesOf(item, prop).slice(0, 1))
    const names = values.flatMap((v) => text(v) ?? [])
    const role = text(valuesOf(item, "role")[0])
    if (names.length === 2)
      return {
        text: `${names[0]} and ${names[1]}: ${(role ?? kind).toLowerCase()}`,
        sha256: cited(values),
      }
  }
  const said = Object.values(item.values)
    .flatMap((cell) => cell.values)
    .filter(byModel)
  const facts = FACTS.flatMap((prop) =>
    valuesOf(item, prop).filter(byModel)
  ).flatMap((v) => text(v) ?? [])
  const name = item.caption || kind
  const about = [...new Set(facts)].filter((f) => f !== name).slice(0, 3)
  return {
    text: `${name}${name === kind ? "" : ` (${inWords(kind)})`}${about.length ? `: ${about.join(", ")}` : ""}`,
    sha256: cited(said),
  }
}

/** "Person" → "person", but "IP address" stays. */
const inWords = (kind: string) =>
  /^[A-Z][A-Z]/.test(kind) ? kind : kind.toLowerCase()

/** One of a goal or a text (AI-009), which has a run view; the others look for a picture's place. */
export const isOfGoal = (inv: { subject_kind: string }) =>
  inv.subject_kind === "goal" || inv.subject_kind === "text"

/** Investigations that haven't come to an end. */
export function stillOpen<T extends { status: string }>(
  investigations: T[]
): T[] {
  return investigations.filter(
    (i) => i.status !== "confirmed" && i.status !== "closed"
  )
}

export type OpenPlace = {
  text: string
  /** The best place, unless nothing fits yet. */
  candidate: CandidateView | null
  /** "2 clues for it, 1 against, 2 other places fit" */
  basis: string
}

/** Where an open investigation stands: the best place that still fits, unchecked. */
export function openPlace(state: GeointState): OpenPlace {
  const { title } = state.investigation
  // One of a goal has its own words for what it looks for, and may never name a place.
  const ofCase = isOfGoal(state.investigation)
  const open = sortCandidates(state.candidates).filter(
    (c) => c.status === "proposed"
  )
  const [best] = open
  if (!best)
    return {
      text: ofCase ? title : `Where was ${title || "the picture"} taken?`,
      candidate: null,
      basis: ofCase ? "Open the investigation" : "No place yet",
    }
  const others = open.length - 1
  const basis = [
    best.supports.length ? `${count(best.supports.length, "clue")} for it` : "",
    best.contradicts.length ? `${best.contradicts.length} against` : "",
    others
      ? `${count(others, "other place")} ${others === 1 ? "fits" : "fit"}`
      : "",
  ].filter(Boolean)
  return {
    text: ofCase
      ? `${title}: ${candidateName(best)} fits`
      : `${title || "The picture"} was taken at ${candidateName(best)}`,
    candidate: best,
    basis: basis.join(", ") || "No clue behind it",
  }
}

export type Proposed = {
  /** The file they were read from; null for a note. */
  sha256: string | null
  text: string
}

const NAMED = 3

/** The proposals that wait, one line for each file they were read from. */
export function proposedLines(proposals: ProposalOut[]): Proposed[] {
  const bySource = new Map<string | null, ProposalOut[]>()
  for (const p of proposals) {
    const sha =
      p.statements.find((s) => s.evidence_sha256)?.evidence_sha256 ?? null
    bySource.set(sha, [...(bySource.get(sha) ?? []), p])
  }
  return [...bySource].map(([sha256, of]) => {
    const names = [
      ...new Set(of.map((p) => p.caption || schemaLabel(p.entity_schema))),
    ]
    const more = names.length - NAMED
    const all = listed(
      more > 0 ? [...names.slice(0, NAMED), `${more} more`] : names
    )
    return {
      sha256,
      text: `${all} ${names.length === 1 ? "belongs" : "belong"} in the graph`,
    }
  })
}

/** Names for hashes, as far as the evidence that was read has them. */
export function namesOf(items: EvidenceOut[] | undefined) {
  const names = new Map(
    items?.map((e) => [e.sha256, e.original_name || e.source_url])
  )
  return (sha256: string) => names.get(sha256) || shortHash(sha256)
}
