import type {
  ExploreChainsIn,
  ExploreCount,
  ExploreSet,
  ExploreTest,
  QuestionCiteEntity,
  QuestionCiteEvidence,
  QuestionListed,
  QuestionOut,
  QuestionStep,
} from "@/api/gen/types.gen"
import {
  askOf,
  DEFAULT_LINKS,
  links,
  readConnections,
  type ConnectionsSearch,
} from "@/features/connections/model"
import {
  isSet,
  keyOf,
  readSearch,
  setText,
  testText,
  type ExploreSearch,
  type Words,
} from "@/features/explore/model"
import { schemaLabel } from "@/features/graph/model"
import { searchOf, type NearbySearch } from "@/features/nearby/model"
import { formatTime, shortHash } from "@/lib/format"

// AI-015: a question, and the searches it was answered with. A step's input is the body of the
// Explorer's own requests, so it opens there, can be changed there, and goes back the same way.

export const MAX_QUESTION = 2000

export type Json = Record<string, unknown>

export const isObject = (v: unknown): v is Json =>
  typeof v === "object" && v !== null && !Array.isArray(v)
export const textOf = (v: unknown): string => (typeof v === "string" ? v : "")
export const numberOf = (v: unknown): number | null =>
  typeof v === "number" && Number.isFinite(v) ? v : null

const omit = (v: object, ...keys: string[]): Json =>
  Object.fromEntries(Object.entries(v).filter(([k]) => !keys.includes(k)))

/** The objects of a list. A list that was cut ends with `{left_out: n}`, which isn't one of them. */
export const rowsOf = (v: unknown): Json[] =>
  Array.isArray(v)
    ? v.filter(isObject).filter((row) => !("left_out" in row))
    : []

/** How many a list that was cut leaves out. */
export function leftOutOf(v: unknown): number {
  const last: unknown = Array.isArray(v) ? v.at(-1) : undefined
  return isObject(last) ? (numberOf(last.left_out) ?? 0) : 0
}

/** What was searched for. Until a step runs, a query is still the text the model wrote it in. */
export function inputOf(step: Pick<QuestionStep, "input">): Json {
  const { input } = step
  const written = input.query
  if (Object.keys(input).length !== 1 || typeof written !== "string")
    return input
  try {
    const read: unknown = JSON.parse(written)
    return isObject(read) ? read : {}
  } catch {
    return {}
  }
}

const setAt = (input: Json, key: string): ExploreSet | undefined => {
  const set = input[key]
  return isSet(set) ? set : undefined
}

// --- where a question belongs -----------------------------------------------------------------

export type Asked = Pick<QuestionOut, "everywhere" | "cases" | "left_out">

/** The one case a question was asked of. */
export const caseOf = (question: Asked): string | undefined =>
  !question.everywhere && question.cases.length === 1
    ? question.cases[0].id
    : undefined

/**
 * The test that holds a search on a screen to the cases of the question, where the screen itself
 * doesn't: without it, a case that was left out would show up there.
 */
export function wallOf(question: Asked): ExploreTest | null {
  const out = question.left_out.map((c) => c.id)
  if (question.everywhere) return out.length ? { not: { case: out } } : null
  return {
    case: question.cases.map((c) => c.id).filter((c) => !out.includes(c)),
  }
}

const walled = (set: ExploreSet, wall: ExploreTest | null): ExploreSet =>
  wall && "find" in set
    ? {
        find: { ...set.find, where: [wall, ...unwalled(set.find.where, wall)] },
      }
    : set

const unwalled = (
  where: ExploreTest[] | undefined,
  wall: ExploreTest | null
): ExploreTest[] =>
  (where ?? []).filter((t) => !wall || keyOf(t) !== keyOf(wall))

const without = (set: ExploreSet, wall: ExploreTest | null): ExploreSet =>
  "find" in set
    ? { find: { ...set.find, where: unwalled(set.find.where, wall) } }
    : set

// --- opened on another screen -----------------------------------------------------------------

/** A step on another screen's address, so that the screen can send it back changed. */
export type StepRef = { questionId: string; seq: number }

export const stepParam = ({ questionId, seq }: StepRef) =>
  `${questionId}.${seq}`

export function readStep(v: unknown): StepRef | null {
  const found = typeof v === "string" ? /^(\w{1,40})\.(\d{1,4})$/.exec(v) : null
  return found ? { questionId: found[1], seq: Number(found[2]) } : null
}

/** A screen's address that can also say which step it was opened from. */
export function withStep<T extends object>(read: (search: Json) => T) {
  return (search: Json): T & { step?: string } => ({
    ...read(search),
    ...(readStep(search.step) ? { step: search.step as string } : {}),
  })
}

const EXPLORER_TOOLS = ["find", "count", "most_connected"]

/** What the Explorer counts anyway, beside what it is asked to. */
const ALWAYS_COUNTED = ["type", "mark", "source", "case"]
const isAlways = (c: ExploreCount) =>
  "field" in c.by && ALWAYS_COUNTED.includes(c.by.field)

/** The Explorer's address for a step, or null for one that doesn't open there. */
export function explorerSearch(
  step: Pick<QuestionStep, "tool" | "input">,
  question: Asked
): ExploreSearch | null {
  if (!EXPLORER_TOOLS.includes(step.tool)) return null
  const input = inputOf(step)
  const set = setAt(input, "set")
  if (!set) return null
  const find = "find" in set ? set.find : { where: [{ in: set }] }
  const wall = wallOf(question)
  const own = unwalled(find.where, wall)
  return readSearch({
    // In a case the Explorer adds the case itself.
    where: wall && !caseOf(question) ? [wall, ...own] : own,
    of: "of" in find ? find.of : undefined,
    columns:
      step.tool === "find" &&
      Array.isArray(input.columns) &&
      input.columns.length
        ? input.columns
        : undefined,
    sort: step.tool === "find" ? input.sort : undefined,
    counts:
      step.tool === "count" && Array.isArray(input.by)
        ? (input.by as ExploreCount[]).filter(
            (c) => !(isObject(c) && isObject(c.by) && isAlways(c))
          )
        : undefined,
  })
}

/** The Connections screen's address for a step, or null for one that doesn't open there. */
export function connectionsSearch(
  step: Pick<QuestionStep, "tool" | "input">,
  question: Asked
): ConnectionsSearch | null {
  if (step.tool !== "find_chains") return null
  const input = inputOf(step)
  const from = setAt(input, "from")
  if (!from) return null
  const to = setAt(input, "to")
  const wall = wallOf(question)
  const avoid = setAt(input, "avoid")
  return readConnections({
    from: walled(from, wall),
    to: to && walled(to, wall),
    by: input.by,
    max: input.max_links === DEFAULT_LINKS ? undefined : input.max_links,
    longer: input.longer,
    hub: input.hub,
    through: input.through,
    avoid: avoid && "ids" in avoid ? avoid.ids : undefined,
    // Matches lead into every other case, also into one that was left out.
    within: input.across === false || caseOf(question) !== undefined,
  })
}

/** What of a step the Connections screen can't show. It stays in the step when that is changed. */
export function hiddenThere(step: Pick<QuestionStep, "tool" | "input">) {
  const avoid = setAt(inputOf(step), "avoid")
  return step.tool === "find_chains" && avoid !== undefined && !("ids" in avoid)
}

const SHAPE = ["where", "of", "columns", "sort", "counts"] as const

/** Whether two addresses ask the Explorer for the same. */
export const sameSearch = (a: ExploreSearch, b: ExploreSearch) =>
  SHAPE.every((k) => keyOf(a[k] ?? null) === keyOf(b[k] ?? null))

export const sameConnections = (a: ConnectionsSearch, b: ConnectionsSearch) =>
  keyOf(readConnections(a)) === keyOf(readConnections(b))

/** Whether it names a saved set, or a place to start from that is still open. */
export function namesSaved(v: unknown): boolean {
  if (Array.isArray(v)) return v.some(namesSaved)
  if (!isObject(v)) return false
  return Object.entries(v).some(
    ([key, of]) =>
      (key === "saved" && typeof of === "string") ||
      key === "start" ||
      key === "run" ||
      namesSaved(of)
  )
}

/** The step's input with what the operator made of it in the Explorer. */
export function fromExplorer(
  step: Pick<QuestionStep, "tool" | "input">,
  question: Asked,
  search: ExploreSearch
): Json {
  const before = omit(inputOf(step), "cursor")
  const where = unwalled(search.where, wallOf(question))
  const only = where.length === 1 && !search.of ? where[0] : null
  const set: ExploreSet =
    only && "in" in only
      ? only.in
      : { find: { ...(search.of ? { of: search.of } : {}), where } }
  if (step.tool === "count") {
    const by = Array.isArray(before.by) ? (before.by as ExploreCount[]) : []
    const next = [...by.filter(isAlways), ...(search.counts ?? [])]
    return { ...before, set, by: next.length ? next : by }
  }
  if (step.tool === "most_connected") return { ...before, set }
  const rest = omit(before, "columns", "sort")
  return {
    ...rest,
    set,
    ...(search.columns ? { columns: search.columns } : {}),
    ...(search.sort ? { sort: search.sort } : {}),
  }
}

/** The same for one that was changed on the Connections screen; null while an end is missing. */
export function fromConnections(
  step: Pick<QuestionStep, "tool" | "input">,
  question: Asked,
  search: ConnectionsSearch
): Json | null {
  const before = inputOf(step)
  const opened = connectionsSearch(step, question)
  const limit = numberOf(before.limit)
  const asked: ExploreChainsIn | null = askOf(search, limit ?? 10)
  if (!asked) return null
  const wall = wallOf(question)
  const { across, avoid } = asked
  const rest = omit(asked, "across", "avoid", "limit")
  const kept: Json = {}
  // Shown by no control of the screen, so it stays as it was.
  if (before.shared !== undefined) kept.shared = before.shared
  if (hiddenThere(step) && !avoid) kept.avoid = before.avoid
  if (search.within === opened?.within) {
    if (before.across !== undefined) kept.across = before.across
  } else if (across === false) kept.across = false
  return {
    ...rest,
    from: without(asked.from, wall),
    ...(asked.to ? { to: without(asked.to, wall) } : {}),
    ...(avoid ? { avoid } : {}),
    ...(limit === null ? {} : { limit }),
    ...kept,
  }
}

/** At most as many as the graph draws, all of one case; else the Explorer is the way there. */
export function graphOf(
  step: Pick<QuestionStep, "tool" | "input" | "result">,
  most: number
): { caseId: string; ids: string[] } | null {
  if (step.tool !== "find") return null
  const set = setAt(inputOf(step), "set")
  if (set && "find" in set && set.find.of === "links") return null
  const rows = rowsOf(step.result?.items)
  const cases = new Set(
    rows.map((r) => (isObject(r.case) ? textOf(r.case.id) : ""))
  )
  const [caseId] = cases
  const ids = rows.map((r) => textOf(r.id)).filter(Boolean)
  return cases.size === 1 && caseId && ids.length
    ? { caseId, ids: ids.slice(0, most) }
    : null
}

// --- in words ---------------------------------------------------------------------------------

const count = (n: number, one: string, many: string) =>
  `${n.toLocaleString("en")} ${n === 1 ? one : many}`

/** What a step names by id, as tests: `useWords` finds their names. */
export function namedIn(
  step: Pick<QuestionStep, "tool" | "input">
): ExploreTest[] {
  const input = inputOf(step)
  const sets = ["set", "from", "to"].flatMap((k) => setAt(input, k) ?? [])
  if (step.tool === "look_at" && textOf(input.entity_id))
    sets.push({ ids: [textOf(input.entity_id)] })
  return sets.flatMap((set) =>
    "find" in set ? (set.find.where ?? []) : [{ in: set }]
  )
}

/** A set as the end of a sentence: "Person; Country: Russia". */
function subject(set: ExploreSet | undefined, words: Words): string {
  if (!set) return "something that can't be read"
  if (!("find" in set)) return setText(set, words)
  const tests = set.find.where ?? []
  if (tests.length) return tests.map((t) => testText(t, words)).join("; ")
  return set.find.of === "links" ? "every relationship" : "every entity"
}

function countedBy(by: unknown, words: Words): string {
  return rowsOf(by)
    .map((c) => {
      const key = isObject(c.by) ? c.by : {}
      const name = key.prop
        ? words.prop(textOf(key.prop)).toLowerCase()
        : textOf(key.field).replaceAll("_", " ")
      return c.per ? `${name} (per ${textOf(c.per)})` : name
    })
    .join(", ")
}

const KIND: Record<string, string> = {
  entity: "entities",
  note: "notes",
  evidence: "files",
}

/** A moment as the app shows it, or the text as it came when it isn't one. */
const clock = (value: unknown) => {
  const text = textOf(value)
  return Number.isNaN(Date.parse(text)) ? text : formatTime(text).text
}

const span = (from: string, to: string) =>
  from && to
    ? `, ${from} to ${to}`
    : from
      ? `, from ${from}`
      : to
        ? `, up to ${to}`
        : ""

/** What a step looked for, in a sentence. */
export function stepText(
  step: Pick<QuestionStep, "tool" | "input" | "result">,
  words: Words
): string {
  const input = inputOf(step)
  const set = (key: string) => subject(setAt(input, key), words)
  switch (step.tool) {
    case "find":
      return `Find ${set("set")}`
    case "count":
      return `Count ${set("set")}, by ${countedBy(input.by, words) || "nothing"}`
    case "find_chains":
      return input.to
        ? `How ${set("from")} is connected to ${set("to")}`
        : `How these are connected with each other: ${set("from")}`
    case "most_connected":
      return `The most connected of ${set("set")}`
    case "look_at": {
      const name = words.entity(textOf(input.entity_id)) ?? "one entity"
      const at = textOf(input.at)
      return `Everything about ${name}${at ? `, as it was on ${at}` : ""}`
    }
    case "list_cases":
      return "The cases this question may use"
    case "list_types":
      return input.type
        ? `What a ${schemaLabel(textOf(input.type))} can have`
        : "The types of entity there are"
    case "search_text": {
      const kinds = Array.isArray(input.kinds)
        ? input.kinds.map((k) => KIND[textOf(k)] ?? textOf(k))
        : []
      return `Search ${kinds.length ? kinds.join(" and ") : "entities, notes and files"} for “${textOf(input.text)}”`
    }
    case "timeline":
      return `When the pictures and videos were made${span(textOf(input.from), textOf(input.to))}`
    case "read_evidence": {
      const file = textOf(input.evidence)
      const name =
        textOf(step.result?.name) ||
        (/^[0-9a-f]{64}$/.test(file) ? shortHash(file) : file)
      return `Read ${name}: ${textOf(input.looking_for)}`
    }
    case "nearby": {
      const point = isObject(input.point) ? input.point : null
      const lat = numberOf(point?.lat)
      const lon = numberOf(point?.lon)
      const radius = numberOf(input.radius_m) ?? 5000
      return `What else was ${
        lat !== null && lon !== null
          ? `within ${(radius / 1000).toLocaleString("en")} km of ${lat}, ${lon}`
          : "in an area"
      }${span(clock(input.from), clock(input.to))}`
    }
    default:
      return schemaLabel(step.tool)
  }
}

/** The address of "What else was here?" for what a step asked; null for one about an area. */
export function nearbySearch(
  step: Pick<QuestionStep, "input">
): NearbySearch | null {
  const input = inputOf(step)
  const point = isObject(input.point) ? input.point : null
  const lat = numberOf(point?.lat)
  const lon = numberOf(point?.lon)
  const from = textOf(input.from)
  const to = textOf(input.to)
  if (lat === null || lon === null || !from || !to) return null
  return searchOf({
    point: { lat, lon },
    radius_m: numberOf(input.radius_m),
    from,
    to,
  })
}

/** What came of a step, in a few words; null when there is nothing to say yet. */
export function foundText(
  step: Pick<QuestionStep, "tool" | "result" | "error">
): string | null {
  if (step.error !== null) return "Didn't work"
  const { result } = step
  if (!result) return null
  if (result.too_large) return "Too much to show"
  const total = numberOf(result.total) ?? 0
  const more = (list: unknown) => rowsOf(list).length + leftOutOf(list)
  switch (step.tool) {
    case "find":
      return `${total.toLocaleString("en")} found`
    case "count":
      return `${total.toLocaleString("en")} counted`
    case "find_chains":
      return result.stopped && !total
        ? "None found yet, the search stopped early"
        : total
          ? `${result.more ? "More than " : ""}${count(total, "chain", "chains")}`
          : `No chain of up to ${links(numberOf(result.searched) ?? 0)}`
    case "most_connected":
      return `${(numberOf(result.linked) ?? 0).toLocaleString("en")} of ${total.toLocaleString("en")} linked`
    case "search_text": {
      const n = more(result.hits)
      return `${result.more ? "More than " : ""}${n.toLocaleString("en")} found`
    }
    case "timeline":
      return count(total, "file", "files")
    case "read_evidence":
      return result.not_read
        ? "Its text couldn't be read"
        : Array.isArray(result.quoted) && result.quoted.length
          ? count(result.quoted.length, "passage", "passages")
          : "Nothing about it"
    case "nearby": {
      const n = more(result.hits)
      const met = more(result.meetings)
      const unread = rowsOf(result.sources).some((s) =>
        ["failed", "incomplete"].includes(textOf(s.state))
      )
      if (!n && unread) return "None found, but not every source was read"
      return `${n.toLocaleString("en")} found${met ? `, ${count(met, "meeting", "meetings")}` : ""}`
    }
    case "list_cases":
      return count(total, "case", "cases")
    default:
      return null
  }
}

/** Where a question of a line comes from, or null for the first. */
export function originText(question: QuestionListed): string | null {
  if (question.changed_step !== null)
    return `From step ${question.changed_step} on`
  return question.parent_id ? "Asked further" : null
}

export const ended = (status: QuestionListed["status"]) =>
  status !== "queued" && status !== "running"

/** How a question stands, in a few words. */
export function standText(
  question: Pick<QuestionListed, "status" | "answer_status">
): string {
  switch (question.status) {
    case "queued":
      return "Waiting"
    case "running":
      return "Being answered"
    case "failed":
      return "No answer"
    case "stopped":
      return "Stopped"
    default:
      return question.answer_status === "not_held"
        ? "Not in the cases"
        : question.answer_status === "partly"
          ? "Answered in part"
          : "Answered"
  }
}

export const citeName = (cite: QuestionCiteEntity | QuestionCiteEvidence) =>
  cite.kind === "entity"
    ? cite.caption || schemaLabel(cite.schema)
    : cite.name || shortHash(cite.sha256)

/** What a question's own calls cost; null before the first. */
export function costText(cost: QuestionOut["cost"]): string | null {
  if (!cost.calls) return null
  const dollars = cost.cost_micros / 1_000_000
  const known = cost.unpriced_calls < cost.calls
  const text = known
    ? `$${dollars.toFixed(dollars < 0.1 ? 3 : 2)}`
    : `${(cost.input_tokens + cost.output_tokens).toLocaleString("en")} tokens, price not set`
  return known && cost.unpriced_calls
    ? `${text} and ${count(cost.unpriced_calls, "call", "calls")} without a price`
    : text
}

// --- a step's own form ------------------------------------------------------------------------

export type StepField = {
  key: string
  label: string
  kind: "text" | "date" | "number" | "time"
  /** Has to be filled in. */
  required?: boolean
}

/** What can be changed in place. The other searches are changed on the screen they open in. */
const FIELDS: Record<string, StepField[]> = {
  look_at: [{ key: "at", label: "As it was on", kind: "date" }],
  search_text: [
    { key: "text", label: "Search for", kind: "text", required: true },
  ],
  timeline: [
    { key: "from", label: "From", kind: "date" },
    { key: "to", label: "To", kind: "date" },
  ],
  read_evidence: [
    { key: "looking_for", label: "Look for", kind: "text", required: true },
    { key: "part", label: "Part of the file", kind: "number" },
  ],
}
const NEARBY: StepField[] = [
  { key: "from", label: "From (UTC)", kind: "time", required: true },
  { key: "to", label: "To (UTC)", kind: "time", required: true },
]
const NEARBY_POINT: StepField[] = [
  { key: "point.lat", label: "Latitude", kind: "number", required: true },
  { key: "point.lon", label: "Longitude", kind: "number", required: true },
  { key: "radius_m", label: "Within (metres)", kind: "number" },
]

export function fieldsOf(
  step: Pick<QuestionStep, "tool" | "input">
): StepField[] {
  if (step.tool !== "nearby") return FIELDS[step.tool] ?? []
  return isObject(inputOf(step).point) ? [...NEARBY_POINT, ...NEARBY] : NEARBY
}

function valueAt(input: Json, key: string): unknown {
  return key
    .split(".")
    .reduce<unknown>((at, k) => (isObject(at) ? at[k] : undefined), input)
}

/** A time in UTC as its field takes it, to the minute. */
const asField = (iso: string) => {
  const at = Date.parse(iso)
  return Number.isNaN(at) ? "" : new Date(at).toISOString().slice(0, 16)
}

/** What a step's form starts with, by field. */
export function formOf(
  step: Pick<QuestionStep, "tool" | "input">
): Record<string, string> {
  const input = inputOf(step)
  return Object.fromEntries(
    fieldsOf(step).map(({ key, kind }) => {
      const value = valueAt(input, key)
      const text = typeof value === "number" ? String(value) : textOf(value)
      return [
        key,
        kind === "time"
          ? asField(text)
          : kind === "date"
            ? text.slice(0, 10)
            : text,
      ]
    })
  )
}

/** The step's input with what the form says; a field that wasn't touched stays as it was. */
export function fromForm(
  step: Pick<QuestionStep, "tool" | "input">,
  form: Record<string, string>
): Json {
  const before = formOf(step)
  const next = structuredClone(inputOf(step))
  for (const { key, kind } of fieldsOf(step)) {
    const text = (form[key] ?? "").trim()
    if (text === before[key]) continue
    const path = key.split(".")
    const last = path.pop() as string
    const at = path.reduce<Json>((o, k) => o[k] as Json, next)
    if (!text) delete at[last]
    else
      at[last] =
        kind === "number"
          ? Number(text)
          : kind === "time"
            ? `${text}:00Z`
            : text
  }
  return next
}
