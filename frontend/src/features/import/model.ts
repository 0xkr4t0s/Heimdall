import { ApiError } from "@/api/errors"
import type {
  EvidenceOut,
  ExploreVocabulary,
  ImportOut,
  TableColumn,
  TableColumnRead,
  TableMapping,
  TableOut,
  TableThing,
  TableValueFrom,
} from "@/api/gen/types.gen"
import { propLabel, schemaLabel } from "@/features/graph/model"

// The import screen's form (GRAPH-009, docs/03 §5.2): a table's mapping as the operator edits it.

// ---- files ----

/** How a file is read: as a table, or as a stream of entities (GRAPH-008). */
export type FileKind = "table" | "stream"

/** What a file of the case can be imported as, by its name and type; null when it can't. */
export function fileKind(
  item: Pick<EvidenceOut, "original_name" | "mime">
): FileKind | null {
  const name = item.original_name?.toLowerCase() ?? ""
  if (/\.(csv|tsv|tab|xlsx|xlsm|xls)$/.test(name)) return "table"
  if (/\.(ftm|ndjson|jsonl|json)$/.test(name)) return "stream"
  if (/csv|tab-separated|spreadsheetml|ms-excel/.test(item.mime)) return "table"
  if (/ndjson|jsonl|json-seq|\+ftm/.test(item.mime)) return "stream"
  return null
}

// ---- the types and properties to choose from ----

type VocabularyType = ExploreVocabulary["types"][number]
type VocabularyProp = ExploreVocabulary["properties"][number]

const COMMON = [
  "Person",
  "Company",
  "Organization",
  "LegalEntity",
  "UserAccount",
  "BankAccount",
  "HdDomain",
  "HdIpAddress",
  "Address",
  "Vehicle",
  "Vessel",
]

/** What the mapping can hold, from the model the Explorer uses too. */
export class Model {
  private readonly types: Map<string, VocabularyType>
  private readonly all: VocabularyProp[]

  constructor(vocabulary: ExploreVocabulary | undefined) {
    this.types = new Map(vocabulary?.types.map((t) => [t.name, t]))
    this.all = vocabulary?.properties ?? []
  }

  /** The two properties that name a link's ends; null for a thing. */
  ends(schema: string): [string, string] | null {
    const link = this.types.get(schema)?.link
    return link ? [link.from, link.to] : null
  }

  isA(schema: string, of: string): boolean {
    return (
      schema === of || (this.types.get(schema)?.kind_of.includes(of) ?? false)
    )
  }

  isFeatured(schema: string, prop: string): boolean {
    return this.types.get(schema)?.featured.includes(prop) ?? false
  }

  /** A type's own and inherited properties, those it is known for first. */
  props(schema: string): VocabularyProp[] {
    const featured = this.types.get(schema)?.featured ?? []
    const rank = (p: VocabularyProp) => {
      const at = featured.indexOf(p.name)
      return at < 0 ? featured.length : at
    }
    const own = new Map<string, VocabularyProp>()
    for (const p of this.all)
      // A property that a type defines anew is the type's.
      if (this.isA(schema, p.of) && (!own.has(p.name) || p.of === schema))
        own.set(p.name, p)
    return [...own.values()].sort(
      (a, b) => rank(a) - rank(b) || a.label.localeCompare(b.label)
    )
  }

  prop(schema: string, name: string): VocabularyProp | undefined {
    return this.props(schema).find((p) => p.name === name)
  }

  label(schema: string, name: string): string {
    return this.prop(schema, name)?.label ?? propLabel(name)
  }

  /** The types to offer, in groups. */
  choices(links: boolean): { label: string; types: string[] }[] {
    const names = [...this.types.values()]
      .filter((t) => !t.is_abstract && Boolean(t.link) === links)
      .map((t) => t.name)
      .sort((a, b) => schemaLabel(a).localeCompare(schemaLabel(b)))
    if (links) return [{ label: "Links", types: names }]
    return [
      { label: "Common", types: COMMON.filter((t) => this.types.has(t)) },
      { label: "Others", types: names.filter((t) => !COMMON.includes(t)) },
    ]
  }
}

// ---- where a value comes from ----

/** The columns a value is taken from. */
export function columnsOf(from: TableValueFrom): string[] {
  if ("column" in from) return from.column ? [from.column] : []
  if ("joined" in from) return from.joined.columns
  return []
}

/** A value the operator added and hasn't said where it comes from yet. */
export const isOpen = (from: TableValueFrom) =>
  ("column" in from && !from.column) ||
  ("joined" in from && from.joined.columns.length === 0) ||
  ("text" in from && !from.text.trim()) ||
  ("thing" in from && !from.thing)

/** Whether the form can be sent: it names something, and nothing is left half filled in. */
export const isComplete = (mapping: TableMapping) =>
  mapping.things.length > 0 &&
  !mapping.things.some((t) => Object.values(t.props).flat().some(isOpen))

export type Use = { thing: string; prop: string }

/** What each column is used for: a property of a thing, or the dates of a link made of many rows. */
export function usesOf(mapping: TableMapping): Map<string, Use[]> {
  const uses = new Map<string, Use[]>()
  const add = (column: string, use: Use) =>
    uses.set(column, [...(uses.get(column) ?? []), use])
  for (const thing of mapping.things) {
    for (const [prop, froms] of Object.entries(thing.props))
      for (const from of froms)
        for (const column of columnsOf(from))
          add(column, { thing: thing.key, prop })
    if (thing.gather?.date)
      add(thing.gather.date, { thing: thing.key, prop: "date" })
  }
  return uses
}

// ---- changing a mapping ----

const withThings = (
  mapping: TableMapping,
  things: TableThing[]
): TableMapping => ({ ...mapping, things })

export function changeThing(
  mapping: TableMapping,
  key: string,
  change: (thing: TableThing) => TableThing
): TableMapping {
  return withThings(
    mapping,
    mapping.things.map((t) => (t.key === key ? change(t) : t))
  )
}

/** The values of a property, one of them changed or, with null, taken away. */
export function setValue(
  thing: TableThing,
  prop: string,
  at: number,
  from: TableValueFrom | null
): TableThing {
  const froms = [...(thing.props[prop] ?? [])]
  if (from) froms[at] = from
  else froms.splice(at, 1)
  const props = { ...thing.props }
  if (froms.length) props[prop] = froms
  else delete props[prop]
  return { ...thing, props, same_by: keptSameBy(thing, props) }
}

export const addValue = (
  thing: TableThing,
  prop: string,
  from: TableValueFrom
): TableThing => setValue(thing, prop, thing.props[prop]?.length ?? 0, from)

/** A column that no longer says anything about the thing can't tell it apart either. */
function keptSameBy(
  thing: TableThing,
  props: TableThing["props"]
): string[] | undefined {
  const of = (p: TableThing["props"]) =>
    new Set(Object.values(p).flat().flatMap(columnsOf))
  const [before, now] = [of(thing.props), of(props)]
  return thing.same_by?.filter((c) => now.has(c) || !before.has(c))
}

const baseKey = (schema: string) => schemaLabel(schema).toLowerCase()

function newKey(mapping: TableMapping, schema: string): string {
  const base = baseKey(schema)
  const taken = new Set(mapping.things.map((t) => t.key))
  for (let n = 1; ; n++) {
    const key = n === 1 ? base : `${base} ${n}`
    if (!taken.has(key)) return key
  }
}

/** Another thing, or a link; a link starts between the first two things that fit its ends. */
export function addThing(
  mapping: TableMapping,
  schema: string,
  model: Model
): TableMapping {
  const thing: TableThing = {
    key: newKey(mapping, schema),
    schema,
    same_by: [],
    props: {},
    gather: null,
  }
  const used = new Set<string>()
  for (const end of model.ends(schema) ?? []) {
    const fits = thingsFor(mapping, model, schema, end, thing.key)
    const found = fits.find((t) => !used.has(t.key))
    if (!found) continue
    used.add(found.key)
    thing.props[end] = [{ thing: found.key }]
  }
  return withThings(mapping, [...mapping.things, thing])
}

/** The things of a row that a property can name. */
export function thingsFor(
  mapping: TableMapping,
  model: Model,
  schema: string,
  prop: string,
  self: string
): TableThing[] {
  const range = model.prop(schema, prop)?.range ?? "Thing"
  return mapping.things.filter(
    (t) => t.key !== self && !model.ends(t.schema) && model.isA(t.schema, range)
  )
}

/** Takes a thing away, with what names it. */
export function removeThing(mapping: TableMapping, key: string): TableMapping {
  return withThings(
    mapping,
    mapping.things
      .filter((t) => t.key !== key)
      .map((t) => withoutLinks(t, (to) => to !== key))
  )
}

function withoutLinks(
  thing: TableThing,
  keep: (key: string, prop: string) => boolean
): TableThing {
  const props = Object.entries(thing.props)
    .map(
      ([prop, froms]) =>
        [
          prop,
          froms.filter((f) => !("thing" in f) || keep(f.thing, prop)),
        ] as const
    )
    .filter(([, froms]) => froms.length)
  return { ...thing, props: Object.fromEntries(props) }
}

function renameThing(
  mapping: TableMapping,
  key: string,
  next: string
): TableMapping {
  const props = (thing: TableThing) =>
    Object.fromEntries(
      Object.entries(thing.props).map(([name, froms]) => [
        name,
        froms.map((f) =>
          "thing" in f && f.thing === key ? { thing: next } : f
        ),
      ])
    )
  return withThings(
    mapping,
    mapping.things.map((t) => ({
      ...t,
      key: t.key === key ? next : t.key,
      props: props(t),
    }))
  )
}

/** Another type for a thing. What the new type has no place for goes. */
export function changeType(
  mapping: TableMapping,
  key: string,
  schema: string,
  model: Model
): TableMapping {
  const old = mapping.things.find((t) => t.key === key)
  // A name that only says the type goes with it.
  if (old && key.replace(/ \d+$/, "") === baseKey(old.schema)) {
    const next = newKey(mapping, schema)
    mapping = renameThing(mapping, key, next)
    key = next
  }
  const changed = changeThing(mapping, key, (thing) => {
    const props = Object.fromEntries(
      Object.entries(thing.props).filter(([name]) => model.prop(schema, name))
    )
    const next = { ...thing, schema, props }
    return { ...next, same_by: keptSameBy(thing, props) }
  })
  // What names this thing may take only what it was before, and it may name others by another rule.
  return withThings(
    changed,
    changed.things.map((t) =>
      withoutLinks(t, (to, prop) =>
        thingsFor(changed, model, t.schema, prop, t.key).some(
          (other) => other.key === to
        )
      )
    )
  )
}

/** Filled by the import itself on a link that stands for many rows. */
const GATHERED = ["startDate", "endDate", "summary"]

/** One link for all rows about a pair, or one for each row. */
export function setGather(
  thing: TableThing,
  gather: TableThing["gather"]
): TableThing {
  if (!gather) return { ...thing, gather: null }
  const props = Object.fromEntries(
    Object.entries(thing.props).filter(([name]) => !GATHERED.includes(name))
  )
  return { ...thing, props, gather, same_by: [] }
}

export const canGather = (model: Model, schema: string) =>
  model.ends(schema) !== null && model.isA(schema, "Interval")

export function setColumnRead(
  mapping: TableMapping,
  column: string,
  change: TableColumnRead
): TableMapping {
  const read = Object.fromEntries(
    Object.entries({ ...mapping.columns?.[column], ...change }).filter(
      ([, value]) => value !== null && value !== undefined && value !== ""
    )
  )
  const columns = { ...mapping.columns }
  if (Object.keys(read).length) columns[column] = read
  else delete columns[column]
  return { ...mapping, columns }
}

// ---- what the operator has to settle ----

export type Question = { column: string; asks: "dates" | "decimal" | "phone" }

/** What the file leaves open about the columns in use. Such values are left out until it is settled. */
export function questionsOf(
  table: TableOut,
  mapping: TableMapping,
  model: Model
): Question[] {
  const uses = usesOf(mapping)
  const things = new Map(mapping.things.map((t) => [t.key, t]))
  const out: Question[] = []
  for (const column of table.columns) {
    const said = mapping.columns?.[column.name]
    const kinds = (uses.get(column.name) ?? []).map((use) => {
      const thing = things.get(use.thing)!
      const kind = model.prop(thing.schema, use.prop)?.kind
      return { thing, kind }
    })
    if (column.dates_unclear && !said?.dates)
      if (kinds.some((k) => k.kind === "date"))
        out.push({ column: column.name, asks: "dates" })
    if (column.decimal_unclear && !said?.decimal)
      if (kinds.some((k) => k.kind === "number"))
        out.push({ column: column.name, asks: "decimal" })
    // A thing with a country of its own has its numbers read by that.
    const national = kinds.some(
      ({ thing, kind }) =>
        kind === "phone" &&
        !Object.keys(thing.props).some(
          (p) => model.prop(thing.schema, p)?.kind === "country"
        )
    )
    if (national && !said?.phone_country && column.examples.some(isNational))
      out.push({ column: column.name, asks: "phone" })
  }
  return out
}

const isNational = (text: string) =>
  /\d{3}/.test(text) && !/^\s*(\+|00|\(\+)/.test(text)

export const LOOKS: Record<TableColumn["looks"], string> = {
  empty: "Empty",
  email: "E-mail addresses",
  url: "Web addresses",
  ip: "IP addresses",
  domain: "Domains",
  lei: "LEI codes",
  date: "Dates",
  phone: "Phone numbers",
  country: "Countries",
  gender: "Genders",
  number: "Numbers",
  text: "Text",
}

/** The countries a phone number can be dialled in, by name. */
export function countries(): { code: string; name: string }[] {
  const names = new Intl.DisplayNames("en", {
    type: "region",
    fallback: "none",
  })
  const letters = [..."ABCDEFGHIJKLMNOPQRSTUVWXYZ"]
  const none = new Set(["EU", "EZ", "QO", "UN", "XA", "XB", "ZZ"])
  return letters
    .flatMap((a) => letters.map((b) => a + b))
    .flatMap((code) => {
      const name = none.has(code) ? undefined : names.of(code)
      // Codes no longer in use stand for a country that has another.
      const now = new Intl.Locale(`und-${code}`).region === code
      return name && now ? [{ code: code.toLowerCase(), name }] : []
    })
    .sort((a, b) => a.name.localeCompare(b.name))
}

// ---- where a form starts ----

const EMPTY: TableMapping = { things: [], columns: {}, blanks: null }

/** Where a mapping came from. */
export type Start = "names" | "empty" | "ai" | `saved:${string}`

/** The mapping a table starts with: one saved for the same columns, else the one its names suggest. */
export function startOf(table: TableOut): Start {
  const saved = table.saved.find((s) => s.same_columns)
  if (saved) return `saved:${saved.id}`
  return table.proposed ? "names" : "empty"
}

export function mappingOf(table: TableOut, start: Start): TableMapping {
  if (start === "names") return table.proposed ?? EMPTY
  const id = start.startsWith("saved:") ? start.slice(6) : null
  return table.saved.find((s) => s.id === id)?.mapping ?? EMPTY
}

// ---- a model's proposal ----

/** What a model takes the columns for (`ai_columns`, docs/03 §5.2). */
export type ColumnProposal = {
  /** Null when nothing in the answer stood. */
  mapping: TableMapping | null
  rows_about: string
  unsure: string[]
  dropped: string[]
  model: string | null
  prompt: string | null
}

const AI_COLUMNS = 200
const AI_ROWS = 8
const AI_CELL = 120

/** What the model is shown: the columns that hold something, and the first rows, both cut short. */
export function aiInput(table: TableOut, about: string) {
  const cut = (text: string) => [...text].slice(0, AI_CELL).join("")
  const shown = table.columns
    .map((column, at) => ({ column, at }))
    .filter(({ column }) => column.filled > 0)
    .slice(0, AI_COLUMNS)
  return {
    evidence_sha256: table.evidence_sha256,
    sheet: table.reading.sheet ?? null,
    rows_total: table.rows,
    columns: shown.map(({ column }) => ({
      name: column.name,
      looks: column.looks,
      filled: column.filled,
      examples: column.examples.slice(0, 3).map(cut),
    })),
    rows: table.first_rows.slice(0, AI_ROWS).map((row) =>
      shown.map(({ at }) => {
        const cell = row.cells[at]
        return cell === null || cell === undefined ? null : cut(cell)
      })
    ),
    about,
  }
}

// ---- errors and results in words ----

/** What the API says is wrong with a mapping: by thing, and the rest. */
export function placedErrors(error: unknown): {
  things: Map<number, string[]>
  others: string[]
} {
  const things = new Map<number, string[]>()
  const others: string[] = []
  const all = error instanceof ApiError ? (error.problem.errors ?? []) : []
  for (const { loc, msg } of all) {
    const at = loc.indexOf("things")
    const n = at < 0 ? undefined : loc[at + 1]
    if (typeof n === "number") {
      const [field] = loc.slice(at + 2).filter((p) => p !== "props")
      const what = field === undefined ? "" : propLabel(String(field))
      const line = what ? `${what}: ${msg}` : msg
      things.set(n, [...(things.get(n) ?? []), line])
    } else {
      const field = loc.filter((p) => !["body", "mapping"].includes(String(p)))
      others.push(field.length ? `${field.join(", ")}: ${msg}` : msg)
    }
  }
  return { things, others }
}

const COUNT = new Intl.NumberFormat("en-US")

export const count = (n: number, one: string, many = `${one}s`) =>
  `${COUNT.format(n)} ${n === 1 ? one : many}`

/** What an import did, in one line. */
export function didWhat(done: ImportOut): string {
  const parts = [`${count(done.created, "new entity", "new entities")}`]
  if (done.updated) parts.push(`${COUNT.format(done.updated)} added to`)
  if (done.unchanged)
    parts.push(`${COUNT.format(done.unchanged)} already known`)
  parts.push(count(done.statements, "value"))
  if (done.merged) parts.push(`${COUNT.format(done.merged)} merged`)
  return parts.join(", ")
}

/** What undoing it did, in one line. */
export function undidWhat(undone: NonNullable<ImportOut["undone"]>): string {
  const parts = [
    `${count(undone.removed, "entity", "entities")} and ${count(undone.retracted, "value")} taken back`,
  ]
  if (undone.kept)
    parts.push(`${count(undone.kept, "value")} kept, stated elsewhere too`)
  if (undone.unmerged)
    parts.push(`${count(undone.unmerged, "merge")} taken apart`)
  return parts.join(", ")
}

export const SEPARATORS: [string, string][] = [
  [",", "Comma"],
  [";", "Semicolon"],
  ["\t", "Tab"],
  ["|", "Vertical bar"],
]

/** The names the API gives the encodings it finds, and what they are for. */
export const ENCODINGS: [string, string][] = [
  ["UTF-8", "Unicode (UTF-8)"],
  ["UTF-16LE", "Unicode (UTF-16)"],
  ["windows-1252", "Western European"],
  ["windows-1250", "Central European"],
  ["windows-1251", "Cyrillic"],
  ["windows-1253", "Greek"],
  ["windows-1254", "Turkish"],
  ["windows-1255", "Hebrew"],
  ["windows-1256", "Arabic"],
  ["Shift_JIS", "Japanese"],
  ["gb18030", "Chinese (simplified)"],
  ["Big5", "Chinese (traditional)"],
  ["EUC-KR", "Korean"],
]
