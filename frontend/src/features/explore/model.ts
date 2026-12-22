import type {
  ExploreCell,
  ExploreCount,
  ExploreItem,
  ExploreMark,
  ExploreSet,
  ExploreSort,
  ExploreTest,
  ExploreType,
  ExploreValue,
  ExploreVocabulary,
} from "@/api/gen/types.gen"
import { MARK_LABEL } from "@/components/state-mark"
import { propLabel, schemaLabel } from "@/features/graph/model"

// GRAPH-011: what the Explorer shows is a query, and the query is the page's address. So Back
// undoes a filter, a search can be kept as a link, and another screen opens one by linking to it.

export type ExploreSearch = {
  where?: ExploreTest[]
  /** Relationships (an Ownership) instead of the things they connect. */
  of?: "links"
  /** Absent: the columns that fit the type searched for. */
  columns?: string[]
  sort?: ExploreSort[]
  /** Counted beside the table, on top of the ones that are always there. */
  counts?: ExploreCount[]
  view?: "map"
  /** The saved set this was opened from. */
  set?: string
}

export const MAX_COLUMNS = 30
/** The API takes 10 counts at once; four are always there. */
export const MAX_COUNTS = 6
/** Entities named one by one in an address; more would make it too long to reload. */
export const MAX_PICKED = 200

// --- reading an address -----------------------------------------------------------------------

type Json = Record<string, unknown>

const isObject = (v: unknown): v is Json =>
  typeof v === "object" && v !== null && !Array.isArray(v)
const isText = (v: unknown): v is string => typeof v === "string"
const texts = (v: unknown): v is string[] => Array.isArray(v) && v.every(isText)
const optional = (v: unknown, is: (v: unknown) => boolean) =>
  v === undefined || is(v)
const only = (v: Json, keys: string[]) =>
  Object.keys(v).every((k) => keys.includes(k))
const isBound = (v: unknown) => isText(v) || typeof v === "number"
const isFlag = (v: unknown) => typeof v === "boolean"
const isSpan = (v: unknown) =>
  isObject(v) &&
  only(v, ["from", "to"]) &&
  optional(v.from, isText) &&
  optional(v.to, isText)

const MARKS = Object.keys(MARK_LABEL)
/** As deep as the API goes. */
const MAX_DEPTH = 12

export function isSet(v: unknown, depth = 0): v is ExploreSet {
  if (!isObject(v) || Object.keys(v).length !== 1 || depth > MAX_DEPTH)
    return false
  if ("ids" in v) return texts(v.ids)
  if ("saved" in v) return isText(v.saved)
  if ("start" in v)
    return (
      isObject(v.start) && only(v.start, ["is"]) && optional(v.start.is, texts)
    )
  if ("run" in v)
    return (
      isObject(v.run) &&
      only(v.run, ["set", "from"]) &&
      isSet(v.run.set, depth + 1) &&
      isSet(v.run.from, depth + 1)
    )
  const find = v.find
  return (
    isObject(find) &&
    only(find, ["of", "where"]) &&
    optional(find.of, (of) => of === "things" || of === "links") &&
    optional(find.where, (w) => isTests(w, depth + 1))
  )
}

const isTests = (v: unknown, depth: number): v is ExploreTest[] =>
  Array.isArray(v) && v.every((t) => isTest(t, depth))

/** Whether it has the shape of a test. What the names in it mean is for the API to say. */
export function isTest(v: unknown, depth = 0): v is ExploreTest {
  if (!isObject(v) || Object.keys(v).length !== 1 || depth > MAX_DEPTH)
    return false
  const [kind, of] = Object.entries(v)[0]
  switch (kind) {
    case "type":
      return (
        isObject(of) &&
        only(of, ["is", "exact"]) &&
        texts(of.is) &&
        optional(of.exact, isFlag)
      )
    case "case":
      return texts(of)
    case "mark":
      return texts(of) && of.every((m) => MARKS.includes(m))
    case "in":
      return isSet(of, depth + 1)
    case "all":
    case "any":
      return isTests(of, depth + 1)
    case "not":
      return isTest(of, depth + 1)
    case "linked":
      return (
        isObject(of) &&
        only(of, ["to", "by", "direction", "link", "at_least"]) &&
        optional(of.to, (s) => isSet(s, depth + 1)) &&
        optional(of.by, texts) &&
        optional(of.direction, (d) =>
          ["either", "out", "in"].includes(d as string)
        ) &&
        optional(of.link, (l) => isTests(l, depth + 1)) &&
        optional(of.at_least, (n) => typeof n === "number")
      )
    case "value":
      return (
        isObject(of) &&
        Object.entries(of).every(([key, given]) =>
          ["props", "kinds", "is", "sources", "evidence", "runs"].includes(key)
            ? texts(given)
            : key === "contains" || key === "starts_with"
              ? isText(given)
              : key === "from" || key === "to"
                ? isBound(given)
                : key === "maybe"
                  ? isFlag(given)
                  : key === "first_seen" || key === "last_seen"
                    ? isSpan(given)
                    : key === "min_confidence" && typeof given === "number"
        )
      )
    default:
      return false
  }
}

const SORT_FIELDS = [
  "caption",
  "type",
  "case",
  "first_seen",
  "last_seen",
  "updated",
]
const COUNT_FIELDS = [
  "type",
  "case",
  "source",
  "mark",
  "prop",
  "first_seen",
  "last_seen",
]

const isKey = (v: unknown, fields: string[]) =>
  isObject(v) &&
  Object.keys(v).length === 1 &&
  ("prop" in v ? isText(v.prop) : fields.includes(v.field as string))
const isSort = (v: unknown): v is ExploreSort =>
  isObject(v) &&
  only(v, ["by", "desc"]) &&
  isKey(v.by, SORT_FIELDS) &&
  optional(v.desc, isFlag)
const isCount = (v: unknown): v is ExploreCount =>
  isObject(v) &&
  only(v, ["by", "per"]) &&
  isKey(v.by, COUNT_FIELDS) &&
  optional(v.per, (p) => ["year", "month", "day"].includes(p as string))

/** Takes from an address what can be understood, and leaves out the rest. */
export function readSearch(search: Json): ExploreSearch {
  const list = <T>(v: unknown, is: (v: unknown) => v is T): T[] =>
    Array.isArray(v) ? v.filter((x) => is(x)) : []
  const where = list(search.where, (t): t is ExploreTest => isTest(t))
  const sort = list(search.sort, isSort).slice(0, 3)
  const counts = list(search.counts, isCount).slice(0, MAX_COUNTS)
  return {
    ...(where.length ? { where } : {}),
    ...(search.of === "links" ? { of: "links" } : {}),
    // An empty list is a choice too: no columns.
    ...(Array.isArray(search.columns)
      ? { columns: list(search.columns, isText).slice(0, MAX_COLUMNS) }
      : {}),
    ...(sort.length ? { sort } : {}),
    ...(counts.length ? { counts } : {}),
    ...(search.view === "map" ? { view: "map" } : {}),
    ...(isText(search.set) && search.set ? { set: search.set } : {}),
  }
}

// --- the query --------------------------------------------------------------------------------

/** The set an address asks for. In a case, only what belongs to it. */
export function setOf(
  search: Pick<ExploreSearch, "where" | "of">,
  caseId?: string
): ExploreSet {
  return {
    find: {
      ...(search.of ? { of: search.of } : {}),
      where: [...(caseId ? [{ case: [caseId] }] : []), ...(search.where ?? [])],
    },
  }
}

function canonical(v: unknown): unknown {
  if (Array.isArray(v)) return v.map(canonical)
  if (!isObject(v)) return v
  return Object.fromEntries(
    Object.keys(v)
      .sort()
      .map((k) => [k, canonical(v[k])])
  )
}

/** The same whichever way round the keys were written. */
export const keyOf = (v: unknown): string => JSON.stringify(canonical(v))

export const hasTest = (where: ExploreTest[] | undefined, test: ExploreTest) =>
  (where ?? []).some((t) => keyOf(t) === keyOf(test))

/** Adds a test, or takes it away when it is there. */
export function toggleTest(
  where: ExploreTest[] | undefined,
  test: ExploreTest
): ExploreTest[] {
  const all = where ?? []
  return hasTest(all, test)
    ? all.filter((t) => keyOf(t) !== keyOf(test))
    : [...all, test]
}

/** "Only these" becomes "all but these", and back. */
export const invert = (test: ExploreTest): ExploreTest =>
  "not" in test ? test.not : { not: test }

/** What a saved set shows when it is opened, in a case or over all of them. */
export function openedSet(
  saved: {
    id: string
    case_id: string | null
    set: ExploreSet | null
    columns: string[]
    sort: ExploreSort[]
  },
  caseId?: string
): ExploreSearch {
  let where: ExploreTest[]
  let of: "links" | undefined
  if (saved.set && "find" in saved.set) {
    where = saved.set.find.where ?? []
    if (saved.set.find.of === "links") of = "links"
  } else where = [{ in: { saved: saved.id } }]
  const own = (id: string): ExploreTest => ({ case: [id] })
  if (caseId) where = where.filter((t) => keyOf(t) !== keyOf(own(caseId)))
  else if (saved.case_id && !hasTest(where, own(saved.case_id)))
    where = [own(saved.case_id), ...where]
  return {
    ...(where.length ? { where } : {}),
    ...(of ? { of } : {}),
    ...(saved.columns.length ? { columns: saved.columns } : {}),
    ...(saved.sort.length ? { sort: saved.sort } : {}),
    set: saved.id,
  }
}

/** A date or a text is as long as the API shows it: what was cut is found by how it starts. */
const SHOWN_CHARS = 1000

/** The test that keeps what has this value too. */
export function valueTest(prop: string, value: ExploreValue): ExploreTest {
  if (value.entity) return { value: { props: [prop], is: [value.entity.id] } }
  if (value.cut || value.value.length >= SHOWN_CHARS)
    return { value: { props: [prop], starts_with: value.value } }
  return { value: { props: [prop], is: [value.value] } }
}

export const typeTest = (schema: string): ExploreTest => ({
  type: { is: [schema], exact: true },
})

// --- sorting ----------------------------------------------------------------------------------

export const sortsBy = (
  sort: ExploreSort[] | undefined,
  by: ExploreSort["by"]
): "ascending" | "descending" | undefined => {
  const first = sort?.[0]
  if (!first || keyOf(first.by) !== keyOf(by)) return undefined
  return first.desc ? "descending" : "ascending"
}

/** A click on a column's title: up, then down, then the usual order again. */
export function nextSort(
  sort: ExploreSort[] | undefined,
  by: ExploreSort["by"]
): ExploreSort[] | undefined {
  const now = sortsBy(sort, by)
  if (!now) return [{ by }]
  return now === "ascending" ? [{ by, desc: true }] : undefined
}

// --- types and columns ------------------------------------------------------------------------

const MAX_AUTO_COLUMNS = 5

/** The one type that a search is about, when it says so. */
export function typeAsked(where: ExploreTest[] | undefined): string | null {
  const types = (where ?? []).flatMap((t) =>
    "type" in t && t.type.is.length === 1 ? t.type.is : []
  )
  return types.at(-1) ?? null
}

/** The columns to show when none were chosen: what matters most for the type searched for. */
export function autoColumns(
  where: ExploreTest[] | undefined,
  vocabulary: ExploreVocabulary | undefined,
  /** The types there are, when a search that has only one needs no type filter for it. */
  present: string[] = []
): string[] {
  const name = typeAsked(where) ?? (present.length === 1 ? present[0] : null)
  const type = vocabulary?.types.find((t) => t.name === name)
  // The name, or what a relationship joins, is the first column anyway.
  return (type?.featured ?? [])
    .filter((p) => !["name", type?.link?.from, type?.link?.to].includes(p))
    .slice(0, MAX_AUTO_COLUMNS)
}

/** The properties that hold the two ends of relationships of these types. */
export const endsOf = (
  vocabulary: ExploreVocabulary | undefined,
  types: string[]
): string[] =>
  (vocabulary?.types ?? []).flatMap((t) =>
    t.link && types.includes(t.name) ? [t.link.from, t.link.to] : []
  )

/** What a row is called; a relationship by what it joins. */
export function nameOf(
  item: ExploreItem,
  vocabulary: ExploreVocabulary | undefined
): string {
  const link = vocabulary?.types.find((t) => t.name === item.schema)?.link
  const end = (prop: string) =>
    item.values[prop]?.values
      .map((v) => v.entity?.caption || v.value)
      .join(", ")
  const from = link && end(link.from)
  const to = link && end(link.to)
  if (link && (from || to))
    return `${from || "?"} ${link.directed ? "→" : "–"} ${to || "?"}`
  return item.caption || schemaLabel(item.schema)
}

export type Relation = {
  /** As a link test names it. */
  by: string
  label: string
  /** What stands at the end the link runs from, and at the other. */
  from: string
  to: string
  directed: boolean
}

/** The relationships that things of these types can have. */
export function relationsOf(
  vocabulary: ExploreVocabulary,
  schemata: string[]
): Relation[] {
  const types = new Map(vocabulary.types.map((t) => [t.name, t]))
  const isKind = (name: string, of: string | null) =>
    of !== null &&
    (name === of || (types.get(name)?.kind_of.includes(of) ?? false))
  const some = (of: string | null) => schemata.some((s) => isKind(s, of))
  const prop = (type: ExploreType, name: string) =>
    vocabulary.properties.find(
      (p) => p.name === name && isKind(type.name, p.of)
    )
  const out: Relation[] = []
  for (const type of vocabulary.types) {
    if (!type.link || type.is_abstract) continue
    const from = prop(type, type.link.from)
    const to = prop(type, type.link.to)
    if (!some(from?.range ?? null) && !some(to?.range ?? null)) continue
    out.push({
      by: type.name,
      label: schemaLabel(type.name),
      from: from?.label ?? propLabel(type.link.from),
      to: to?.label ?? propLabel(type.link.to),
      directed: type.link.directed,
    })
  }
  for (const p of vocabulary.properties) {
    // The ends of a relationship are the relationship itself.
    if (p.kind !== "entity" || types.get(p.of)?.link) continue
    if (!some(p.of) && !some(p.range)) continue
    out.push({
      by: `${p.of}:${p.name}`,
      label: `${p.label} (${schemaLabel(p.of)})`,
      from: schemaLabel(p.of),
      to: p.label,
      directed: true,
    })
  }
  return out.sort((a, b) => a.label.localeCompare(b.label))
}

// --- in words ---------------------------------------------------------------------------------

/** How to name what a query names by id. */
export type Words = {
  prop: (name: string) => string
  kind: (prop: string) => string | undefined
  source: (name: string) => string
  caseTitle: (id: string) => string | undefined
  entity: (id: string) => string | undefined
  set: (id: string) => string | undefined
}

const REGIONS = new Intl.DisplayNames(["en"], { type: "region" })

/** A value as the operator reads it: a country by its name, not its code. */
export function valueText(kind: string | undefined, value: string): string {
  if (kind !== "country" || !/^[a-z]{2}$/i.test(value)) return value
  try {
    return REGIONS.of(value.toUpperCase()) ?? value
  } catch {
    return value
  }
}

const or = (parts: string[]) =>
  parts.length > 4
    ? `${parts.slice(0, 3).join(", ")} or ${parts.length - 3} others`
    : parts.length > 1
      ? `${parts.slice(0, -1).join(", ")} or ${parts.at(-1)}`
      : (parts[0] ?? "")

const span = (from: unknown, to: unknown) =>
  from !== undefined && to !== undefined
    ? from === to
      ? `${from}`
      : `${from} to ${to}`
    : from !== undefined
      ? `from ${from}`
      : `up to ${to}`

const count = (n: number, one: string, many: string) =>
  `${n.toLocaleString("en")} ${n === 1 ? one : many}`
export const entities = (n: number) => count(n, "entity", "entities")

/** A set in words, for a sentence. */
export function setText(set: ExploreSet | undefined, words: Words): string {
  if (!set) return "anything"
  if ("saved" in set) return `the set ${words.set(set.saved) ?? "that is gone"}`
  if ("ids" in set) {
    const names = set.ids.slice(0, 2).map((id) => words.entity(id))
    return set.ids.length <= 2 && names.every((n) => n !== undefined)
      ? or(names as string[])
      : `${set.ids.length.toLocaleString("en")} chosen ${set.ids.length === 1 ? "entity" : "entities"}`
  }
  if ("start" in set)
    return set.start.is?.length
      ? `a start still to be chosen (${or(set.start.is.map(schemaLabel))})`
      : "a start still to be chosen"
  if ("run" in set)
    return `${setText(set.run.set, words)}, started from ${setText(set.run.from, words)}`
  const tests = set.find.where ?? []
  return tests.length
    ? `(${tests.map((t) => testText(t, words)).join("; ")})`
    : "anything"
}

/** One test in the operator's words, for its chip. */
export function testText(test: ExploreTest, words: Words): string {
  if ("type" in test) return or(test.type.is.map(schemaLabel))
  if ("case" in test)
    return `Case: ${or(test.case.map((id) => words.caseTitle(id) ?? "a deleted case"))}`
  if ("mark" in test) return or(test.mark.map((m) => MARK_LABEL[m]))
  if ("in" in test) return `In ${setText(test.in, words)}`
  if ("not" in test) return `Not: ${testText(test.not, words)}`
  if ("all" in test)
    return test.all.map((t) => testText(t, words)).join(" and ") || "Anything"
  if ("any" in test) return test.any.map((t) => testText(t, words)).join(" or ")
  if ("linked" in test) {
    const { to, by, at_least, direction, link } = test.linked
    const how = by?.length
      ? ` by ${or(by.map((b) => relationText(b, words)))}`
      : ""
    const way =
      direction === "out" ? " (from it)" : direction === "in" ? " (to it)" : ""
    const many = at_least && at_least > 1 ? `at least ${at_least} of ` : ""
    const where = link?.length
      ? `, where ${link.map((t) => testText(t, words)).join("; ")}`
      : ""
    return `Linked to ${many}${setText(to, words)}${how}${way}${where}`
  }
  const v = test.value
  const props = [
    ...(v.props ?? []).map(words.prop),
    ...(v.kinds ?? []).map((k) => `any ${k}`),
  ]
  const kind =
    v.kinds?.[0] ?? (v.props?.[0] ? words.kind(v.props[0]) : undefined)
  const says: string[] = []
  if (v.is)
    says.push(or(v.is.map((x) => words.entity(x) ?? valueText(kind, x))))
  if (v.contains !== undefined) says.push(`contains “${v.contains}”`)
  if (v.starts_with !== undefined)
    says.push(`starts with “${v.starts_with.slice(0, 60)}”`)
  if (v.from !== undefined || v.to !== undefined)
    says.push(span(v.from, v.to) + (v.maybe ? ", or maybe" : ""))
  const about: string[] = []
  if (v.sources) about.push(`from ${or(v.sources.map(words.source))}`)
  if (v.first_seen)
    about.push(`first seen ${span(v.first_seen.from, v.first_seen.to)}`)
  if (v.last_seen)
    about.push(`last seen ${span(v.last_seen.from, v.last_seen.to)}`)
  if (v.evidence)
    about.push(`citing ${count(v.evidence.length, "file", "files")}`)
  if (v.runs) about.push(`from ${count(v.runs.length, "run", "runs")}`)
  if (v.min_confidence !== undefined)
    about.push(`at least ${Math.round(v.min_confidence * 100)}% sure`)
  const subject = or(props)
  const head = says.length
    ? `${subject || "Any value"}: ${says.join(", ")}`
    : subject
      ? `Has ${subject}`
      : ""
  const text = [head, ...about].filter(Boolean).join(", ")
  return text.charAt(0).toUpperCase() + text.slice(1)
}

function relationText(by: string, words: Words): string {
  const [type, prop] = by.split(":")
  if (prop) return `${words.prop(prop)} (${schemaLabel(type)})`
  return /^[A-Z]/.test(by) ? schemaLabel(by) : words.prop(by)
}

/** Ids whose names the chips need. A long list is shown by its number only. */
export function namedIds(
  where: ExploreTest[] | undefined,
  kind: (prop: string) => string | undefined
): { ids: string[]; saved: string[] } {
  const ids = new Set<string>()
  const saved = new Set<string>()
  const ofSet = (set: ExploreSet | undefined) => {
    if (!set) return
    if ("saved" in set) saved.add(set.saved)
    else if ("ids" in set) {
      if (set.ids.length <= 2) set.ids.forEach((id) => ids.add(id))
    } else if ("run" in set) {
      ofSet(set.run.set)
      ofSet(set.run.from)
    } else if ("find" in set) (set.find.where ?? []).forEach(ofTest)
  }
  const ofTest = (test: ExploreTest) => {
    if ("in" in test) ofSet(test.in)
    else if ("not" in test) ofTest(test.not)
    else if ("all" in test) test.all.forEach(ofTest)
    else if ("any" in test) test.any.forEach(ofTest)
    else if ("linked" in test) {
      ofSet(test.linked.to)
      test.linked.link?.forEach(ofTest)
    } else if (
      "value" in test &&
      (test.value.kinds?.includes("entity") ||
        test.value.props?.some((p) => kind(p) === "entity"))
    )
      test.value.is?.slice(0, 4).forEach((id) => ids.add(id))
  }
  ;(where ?? []).forEach(ofTest)
  return { ids: [...ids].slice(0, 100), saved: [...saved] }
}

// --- on the map -------------------------------------------------------------------------------

export const MAP_COLUMNS = ["latitude", "longitude"]

/** The part of a set that says where it is. */
export function placedSet(
  search: Pick<ExploreSearch, "where" | "of">,
  caseId?: string
): ExploreSet {
  return setOf(
    {
      ...search,
      where: [
        ...(search.where ?? []),
        ...MAP_COLUMNS.map((p) => ({ value: { props: [p] } })),
      ],
    },
    caseId
  )
}

export type Place = {
  item: ExploreItem
  latitude: number
  longitude: number
}

const coordinate = (cell: ExploreCell | undefined, limit: number) => {
  // With two of either, which belongs to which isn't known.
  if (cell?.total !== 1) return null
  const text = cell.values[0]?.value.trim()
  const n = text ? Number(text) : NaN
  return Number.isFinite(n) && Math.abs(n) <= limit ? n : null
}

export function placeOf(item: ExploreItem): Place | null {
  const latitude = coordinate(item.values.latitude, 90)
  const longitude = coordinate(item.values.longitude, 180)
  return latitude === null || longitude === null
    ? null
    : { item, latitude, longitude }
}

export const ALL_MARKS = MARKS as ExploreMark[]
