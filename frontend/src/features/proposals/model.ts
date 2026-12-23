import type {
  DecidedProposal,
  DecidedStatement,
  DecisionOut,
  ProposalOut,
  ProposedStatement,
} from "@/api/gen/types.gen"

export type Statement = ProposedStatement | DecidedStatement

/** A proposal in the list: one that waits, or one that was decided and can be taken back. */
export type Entry =
  | { id: string; proposal: ProposalOut; decision: null }
  | { id: string; proposal: DecidedProposal; decision: DecisionOut }

/** What one evidence item, or none, was read for. */
export type SourceGroup = {
  /** Null for values without an evidence item. */
  sha256: string | null
  entries: Entry[]
  /** How many of them wait. */
  left: number
}

/** What the operator changed on a proposal before deciding: lines left out, and new values. */
export type Draft = { off: number[]; edits: Record<number, string> }
export const NO_DRAFT: Draft = { off: [], edits: {} }

export type Citation = { quote?: string; start?: number; end?: number }

export function citationOf(st: Statement): Citation {
  const meta = (st.ai_meta ?? {}) as Record<string, unknown>
  return {
    quote: typeof meta.quote === "string" ? meta.quote : undefined,
    start: typeof meta.start === "number" ? meta.start : undefined,
    end: typeof meta.end === "number" ? meta.end : undefined,
  }
}

/** The value the entity is called by, if one of its own values is its name. */
export function nameOf(entry: Entry, sha256?: string | null) {
  const { caption, statements } = entry.proposal
  return (statements as Statement[]).find(
    (st) =>
      st.prop_type !== "entity" &&
      (st.value === caption ||
        ("edited_to" in st && st.edited_to === caption)) &&
      (sha256 === undefined || st.evidence_sha256 === sha256)
  )
}

/** The value shown first: the name, else the first that says where it was read. */
export function leadOf(entry: Entry): Statement {
  const statements = entry.proposal.statements as Statement[]
  const name = nameOf(entry)
  if (name?.evidence_sha256) return name
  return statements.find((st) => st.evidence_sha256) ?? statements[0]
}

const firstId = (entry: Entry) =>
  Math.min(...entry.proposal.statements.map((st) => st.id))

/**
 * Proposals by the item they were read from, the source read last at the top, each in the order they
 * were made: a decision changes a line's mark and not its place.
 */
export function bySource(
  open: ProposalOut[],
  decisions: DecisionOut[]
): SourceGroup[] {
  const entries: Entry[] = open.map((proposal) => ({
    id: proposal.id,
    proposal,
    decision: null,
  }))
  const seen = new Set(open.map((p) => p.id))
  for (const decision of decisions)
    for (const proposal of decision.proposals) {
      // Decided, taken back and open again, or decided twice: the newest word counts.
      if (seen.has(proposal.id)) continue
      seen.add(proposal.id)
      entries.push({ id: proposal.id, proposal, decision })
    }
  const groups = new Map<string | null, SourceGroup>()
  for (const entry of entries) {
    if (!entry.proposal.statements.length) continue
    const sha256 = leadOf(entry).evidence_sha256 ?? null
    const group = groups.get(sha256) ?? { sha256, entries: [], left: 0 }
    group.entries.push(entry)
    if (!entry.decision) group.left += 1
    groups.set(sha256, group)
  }
  for (const group of groups.values())
    group.entries.sort((a, b) => firstId(a) - firstId(b))
  return [...groups.values()].sort(
    (a, b) => firstId(b.entries[0]) - firstId(a.entries[0])
  )
}

/** The next one that waits after `id` in the list, from the top again at its end. */
export function nextOpen(
  entries: Entry[],
  id: string | undefined,
  except: ReadonlySet<string> = new Set()
): Entry | undefined {
  const at = entries.findIndex((e) => e.id === id)
  return [...entries.slice(at + 1), ...entries.slice(0, at + 1)].find(
    (e) => !e.decision && e.id !== id && !except.has(e.id)
  )
}

/** The lines that would be accepted. */
export function chosenLines(proposal: ProposalOut, draft: Draft): number[] {
  return proposal.statements
    .map((st) => st.id)
    .filter((id) => !draft.off.includes(id))
}

/** An edited line that is to be accepted has nothing in it. */
export function hasBlank(proposal: ProposalOut, draft: Draft): boolean {
  return chosenLines(proposal, draft).some(
    (id) => draft.edits[id] !== undefined && !draft.edits[id].trim()
  )
}

/** A proposal and the operator's changes to it, as the API takes them. */
export function choiceOf(proposal: ProposalOut, draft: Draft) {
  const ids = chosenLines(proposal, draft)
  const edits = Object.fromEntries(
    ids.flatMap((id) =>
      draft.edits[id] === undefined ? [] : [[String(id), draft.edits[id]]]
    )
  )
  return { id: proposal.id, statement_ids: ids, edits }
}

// ---------- the text ----------

/** The most the API gives at once, in characters. */
export const PART = 200_000
/** Parts share this much, so that a passage at the end of one is whole in the next. */
const SHARED = 10_000
export const STEP = PART - SHARED

/** Where the part starts that has the character at `start` in it. */
export function partWith(start: number | undefined): number {
  return start === undefined ? 0 : Math.floor(start / STEP) * STEP
}

type Span = { start: number; end: number }

/**
 * The API counts characters, JavaScript two units for one outside the basic plane (an emoji): the
 * place in `text` of its nth character.
 */
export function toUnits(text: string): (n: number) => number {
  if (!/[\ud800-\udbff]/.test(text)) return (n) => Math.min(n, text.length)
  const at: number[] = []
  let units = 0
  for (const char of text) {
    at.push(units)
    units += char.length
  }
  at.push(units)
  return (n) => at[Math.min(n, at.length - 1)]
}

const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")

/** Where `wanted` is in `text`: as written, else with other spacing or capitals. */
function find(text: string, wanted: string): Span | null {
  const words = wanted.trim()
  if (!words) return null
  const exact = text.indexOf(words)
  if (exact >= 0) return { start: exact, end: exact + words.length }
  const loose = new RegExp(words.split(/\s+/).map(escaped).join("\\s+"), "iu")
  const match = loose.exec(text)
  return match
    ? { start: match.index, end: match.index + match[0].length }
    : null
}

const sameWords = (a: string, b: string) =>
  a.replace(/\s+/g, " ").trim() === b.replace(/\s+/g, " ").trim()

/**
 * The passage a value cites, in a part of the text that starts at character `offset`. The place on
 * record counts when the quote stands there; a case investigation records the quote alone.
 */
export function passageOf(
  text: string,
  units: (n: number) => number,
  offset: number,
  { quote, start, end }: Citation
): Span | null {
  if (start !== undefined && end !== undefined && start >= offset) {
    const span = { start: units(start - offset), end: units(end - offset) }
    const there = text.slice(span.start, span.end)
    if (there && (quote === undefined || sameWords(there, quote))) return span
  }
  return quote === undefined ? null : find(text, quote)
}

/** The value itself inside its passage; null when it is written another way there, like a date. */
export function valueIn(
  text: string,
  passage: Span,
  value: string
): Span | null {
  const found = find(text.slice(passage.start, passage.end), value)
  return (
    found && {
      start: passage.start + found.start,
      end: passage.start + found.end,
    }
  )
}

export type Mark = Span & {
  /** The passage of the chosen value, the chosen value in it, or the name of a proposal. */
  kind: "passage" | "value" | "name"
  entryId: string
}
export type Segment = {
  text: string
  passage: boolean
  value: boolean
  /** The proposal named here. */
  names: string | null
}

/** The text cut where a mark begins or ends. */
export function segmentsOf(text: string, marks: Mark[]): Segment[] {
  const cuts = [
    ...new Set([0, text.length, ...marks.flatMap((m) => [m.start, m.end])]),
  ].sort((a, b) => a - b)
  const sorted = [...marks].sort((a, b) => a.start - b.start)
  let coming = 0
  let over: Mark[] = []
  const out: Segment[] = []
  for (let i = 0; i + 1 < cuts.length; i++) {
    const [start, end] = [cuts[i], cuts[i + 1]]
    while (coming < sorted.length && sorted[coming].start <= start)
      over.push(sorted[coming++])
    over = over.filter((m) => m.end > start)
    out.push({
      text: text.slice(start, end),
      passage: over.some((m) => m.kind === "passage"),
      value: over.some((m) => m.kind === "value"),
      names: over.find((m) => m.kind === "name")?.entryId ?? null,
    })
  }
  return out
}

/**
 * A part of a source's text with the chosen value's passage in it, that value where the passage has it
 * word for word, and the name of every proposal read from this source.
 */
export function markedText({
  text,
  offset,
  sha256,
  entries,
  chosen,
}: {
  text: string
  /** The character of the whole text that this part starts at. */
  offset: number
  sha256: string
  entries: Entry[]
  chosen: { entry: Entry; statement: Statement }
}): { segments: Segment[]; passage: Span | null } {
  if (!text) return { segments: [], passage: null }
  const units = toUnits(text)
  const marks: Mark[] = []
  for (const entry of entries) {
    const name = nameOf(entry, sha256)
    const cited = name && passageOf(text, units, offset, citationOf(name))
    const at = cited && valueIn(text, cited, name.value)
    if (at) marks.push({ ...at, kind: "name", entryId: entry.id })
  }
  const { entry, statement } = chosen
  const passage = passageOf(text, units, offset, citationOf(statement))
  if (passage) {
    marks.push({ ...passage, kind: "passage", entryId: entry.id })
    // A link's value is an id.
    const value =
      statement.prop_type === "entity"
        ? null
        : valueIn(text, passage, statement.value)
    if (value) marks.push({ ...value, kind: "value", entryId: entry.id })
  }
  return { segments: segmentsOf(text, marks), passage }
}
