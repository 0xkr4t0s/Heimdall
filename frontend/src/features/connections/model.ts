import type {
  ExploreChain,
  ExploreChains,
  ExploreChainsIn,
  ExploreLink,
  ExploreSet,
  ExploreThing,
} from "@/api/gen/types.gen"
import { isSet } from "@/features/explore/model"
import { propLabel, schemaLabel } from "@/features/graph/model"

// GRAPH-012: how two things, or two sets, are connected. Like the Explorer's, the question is the
// page's address, so a screen opens one by linking to it and Back undoes a change.

export type ConnectionsSearch = {
  from?: ExploreSet
  /** Absent: how the entities of `from` are connected with each other. */
  to?: ExploreSet
  /** Only these relationships and properties. */
  by?: string[]
  max?: number
  /** Also chains this much longer than the shortest. */
  longer?: number
  hub?: number
  /** Things to go through however much they connect, and things to look round. */
  through?: string[]
  avoid?: string[]
  /** Stay in one case. */
  within?: true
}

export const DEFAULT_LINKS = 5
export const MAX_LINKS = 8
export const DEFAULT_HUB = 100
/** The API's limit for each end. */
export const MAX_ENDS = 10_000
export const CHAINS = 10
export const MAX_CHAINS = 100
const MAX_NAMED = 200

type Json = Record<string, unknown>

const whole = (v: unknown, from: number, to: number) =>
  typeof v === "number" && Number.isInteger(v) && v >= from && v <= to
    ? v
    : undefined

const texts = (v: unknown): string[] | undefined => {
  const all = Array.isArray(v)
    ? v.filter((x): x is string => typeof x === "string" && x !== "")
    : []
  return all.length ? [...new Set(all)].slice(0, MAX_NAMED) : undefined
}

const end = (v: unknown): ExploreSet | undefined =>
  isSet(v) && !("ids" in v && v.ids.length === 0) ? v : undefined

/** Takes from an address what can be understood, and leaves out the rest. */
export function readConnections(search: Json): ConnectionsSearch {
  const read: ConnectionsSearch = {
    from: end(search.from),
    to: end(search.to),
    by: texts(search.by),
    max: whole(search.max, 1, MAX_LINKS),
    longer: whole(search.longer, 1, 2),
    hub: whole(search.hub, 1, 100_000),
    through: texts(search.through),
    avoid: texts(search.avoid),
    within: search.within === true ? true : undefined,
  }
  return tidy(read)
}

/** Without what isn't set, so that the address stays short. */
export function tidy(search: ConnectionsSearch): ConnectionsSearch {
  return Object.fromEntries(
    Object.entries(search).filter(
      ([, v]) => v !== undefined && !(Array.isArray(v) && v.length === 0)
    )
  )
}

const isOne = (set: ExploreSet) => "ids" in set && set.ids.length === 1

/** What to ask the API, or null while an end is still to be chosen. */
export function askOf(
  search: ConnectionsSearch,
  limit: number
): ExploreChainsIn | null {
  const { from, to } = search
  if (!from || (!to && isOne(from))) return null
  return {
    from,
    ...(to ? { to } : {}),
    ...(search.by ? { by: search.by } : {}),
    max_links: search.max ?? DEFAULT_LINKS,
    ...(search.longer ? { longer: search.longer } : {}),
    ...(search.hub ? { hub: search.hub } : {}),
    ...(search.through ? { through: search.through } : {}),
    ...(search.avoid ? { avoid: { ids: search.avoid } } : {}),
    ...(search.within ? { across: false } : {}),
    limit,
  }
}

/** The page's address for a question that was asked, or null when an address can't say it. */
export function searchOf(chains: ExploreChainsIn): ConnectionsSearch | null {
  const { avoid, shared } = chains
  if (shared || (avoid && !("ids" in avoid))) return null
  return readConnections({
    ...chains,
    max: chains.max_links === DEFAULT_LINKS ? undefined : chains.max_links,
    hub: chains.hub === DEFAULT_HUB ? undefined : chains.hub,
    avoid: avoid?.ids,
    within: chains.across === false,
  })
}

// --- in words ---------------------------------------------------------------------------------

export const nameOfThing = (thing: ExploreThing) =>
  thing.caption || schemaLabel(thing.schema)

/** "E-Mail" is "e-mail" inside a sentence; "IMO Number" keeps its IMO. */
const inSentence = (label: string) =>
  label
    .split(" ")
    .map((w) => (w.length > 1 && w === w.toUpperCase() ? w : w.toLowerCase()))
    .join(" ")

/** Labels that need an "is" to be a verb: "associated with", but not "owns". */
const NEEDS_IS = /^(associated|awarded|involved|linked|related|same) /

/** One link as a sentence: `first`, `verb`, `second`, `rest`. */
export type Sentence = {
  first: ExploreThing
  verb: string
  second: ExploreThing
  /** Follows the second name directly. */
  rest: string
}

const MAX_SAID = 4
const MAX_SAID_CHARS = 80

function saidOf(values: ExploreLink["values"]): string {
  const said = Object.entries(values)
    .slice(0, MAX_SAID)
    .map(([prop, all]) => {
      const text = all.join(", ")
      const cut =
        text.length > MAX_SAID_CHARS
          ? `${text.slice(0, MAX_SAID_CHARS)}…`
          : text
      return `${propLabel(prop).toLowerCase()}: ${cut}`
    })
  return said.length ? ` (${said.join("; ")})` : ""
}

export function sentenceOf(
  link: ExploreLink,
  a: ExploreThing,
  b: ExploreThing
): Sentence {
  // Said the way it runs, whichever way the chain goes over it.
  const [first, second] = link.forward === false ? [b, a] : [a, b]
  switch (link.kind) {
    case "same":
      return {
        first,
        verb: `(${first.case.title}) is the same as`,
        second,
        rest: ` (${second.case.title}): ${link.label}`,
      }
    case "value":
      return {
        first,
        verb: "and",
        second,
        rest: ` have the same ${inSentence(link.label)}${
          link.value ? `: ${link.value}` : ""
        }`,
      }
    case "property":
      return {
        first,
        verb: "names",
        second,
        rest: ` as ${inSentence(link.label)}`,
      }
    case "relation": {
      const said = saidOf(link.values)
      // A relationship without a verb of its own is called by its type: "Similar".
      if (!/^[a-z]/.test(link.label))
        return {
          first,
          verb: "and",
          second,
          rest: ` are linked by “${link.label || schemaLabel(link.name)}”${said}`,
        }
      const verb = NEEDS_IS.test(link.label) ? `is ${link.label}` : link.label
      // "is same avatar as" is no English.
      return {
        first,
        verb: verb.replace(/^is same/, "has the same"),
        second,
        rest: said,
      }
    }
  }
}

export const sentenceText = (s: Sentence) =>
  `${nameOfThing(s.first)} ${s.verb} ${nameOfThing(s.second)}${s.rest}.`

/** A chain as text to paste into a note: a sentence a link, with who says so and its evidence. */
export function chainText(
  chain: ExploreChain,
  sourceTitle: (source: string) => string
): string {
  return chain.links
    .flatMap((links, n) =>
      links.map((link) => {
        const says = [
          link.sources.length
            ? `Source: ${link.sources.map(sourceTitle).join(", ")}.`
            : "",
          link.evidence.length
            ? `Evidence (SHA-256): ${link.evidence.join(", ")}.`
            : "",
        ].filter(Boolean)
        return [
          sentenceText(sentenceOf(link, chain.things[n], chain.things[n + 1])),
          ...says,
        ].join(" ")
      })
    )
    .join("\n")
}

export const links = (n: number) =>
  `${n.toLocaleString("en")} ${n === 1 ? "link" : "links"}`

/** What was found, in one line. */
export function resultText(found: ExploreChains): string {
  if (!found.chains.length)
    return found.stopped
      ? "No chain found yet"
      : `No chain of up to ${links(found.searched)}`
  const n = `${found.more ? "More than " : ""}${found.total.toLocaleString("en")}`
  const shortest = links(found.chains[0].length)
  return found.total === 1 && !found.more
    ? `1 chain, with ${shortest}`
    : `${n} chains, the shortest with ${shortest}`
}

// --- drawn ------------------------------------------------------------------------------------

export type ChainNode = {
  id: string
  caption: string
  schema: string
  /** 0 for the ends, which are drawn larger. */
  depth: number
}
export type ChainEdge = {
  source_id: string
  target_id: string
  schema: string
  prop: null
  rel_entity_id: null
  directed: boolean
  label: string
  /** The same thing in two cases: a match, which nobody stated. */
  dashed: boolean
}
export type ChainGraph = {
  nodes: ChainNode[]
  edges: ChainEdge[]
  positions: ReadonlyMap<string, { x: number; y: number }>
}

const COLUMN = 200
const ROW = 90

const edgeLabel = (link: ExploreLink) =>
  link.kind === "value"
    ? `same ${inSentence(link.label)}`
    : link.kind === "same"
      ? "same thing"
      : link.kind === "property"
        ? inSentence(link.label)
        : link.label

/** One line between two things, whatever links them; the sentences have each link. */
function edgeOf(
  a: ExploreThing,
  b: ExploreThing,
  between: ExploreLink[]
): ChainEdge {
  const ways = new Set(between.map((l) => l.forward))
  // An arrow only where all that links them runs one way.
  const way = ways.size === 1 ? [...ways][0] : null
  const [source, target] = way === false ? [b, a] : [a, b]
  const labels = [...new Set(between.map(edgeLabel))]
  return {
    source_id: source.id,
    target_id: target.id,
    schema: between[0]?.name ?? "",
    prop: null,
    rel_entity_id: null,
    directed: way !== null && way !== undefined,
    label:
      labels.length > 1
        ? `${labels[0]} +${labels.length - 1}`
        : (labels[0] ?? ""),
    dashed: between.length > 0 && between.every((l) => l.kind === "same"),
  }
}

const pairKey = (a: string, b: string) => (a < b ? `${a} ${b}` : `${b} ${a}`)

/** All chains in one picture, read from left to right: one end, what lies between, the other end. */
export function graphOfChains(
  chains: ExploreChain[],
  twoEnds: boolean
): ChainGraph {
  const nodes = new Map<string, ChainNode>()
  const edges = new Map<string, ChainEdge>()
  const column = new Map<string, number>()
  const longest = Math.max(0, ...chains.map((c) => c.length))
  for (const { things, links } of chains) {
    // Without a second end, one chain's end is another's start: it goes on where that one is.
    const known = twoEnds ? -1 : things.findIndex((t) => column.has(t.id))
    const shift = known < 0 ? 0 : (column.get(things[known].id) ?? 0) - known
    things.forEach((thing, n) => {
      const last = n === things.length - 1
      const isEnd = n === 0 || last
      const seen = nodes.get(thing.id)
      if (!seen)
        nodes.set(thing.id, {
          id: thing.id,
          caption: thing.caption,
          schema: thing.schema,
          depth: isEnd ? 0 : 1,
        })
      else if (isEnd) seen.depth = 0
      if (twoEnds) {
        const at = last ? longest : n
        column.set(thing.id, Math.min(column.get(thing.id) ?? at, at))
      } else if (!column.has(thing.id)) column.set(thing.id, n + shift)
      if (last) return
      const next = things[n + 1]
      const key = pairKey(thing.id, next.id)
      if (!edges.has(key)) edges.set(key, edgeOf(thing, next, links[n] ?? []))
    })
  }
  const columns = new Map<number, string[]>()
  for (const [id, at] of column)
    columns.set(at, [...(columns.get(at) ?? []), id])
  const positions = new Map<string, { x: number; y: number }>()
  for (const [at, ids] of columns)
    ids.forEach((id, row) =>
      positions.set(id, {
        x: at * COLUMN,
        // Every second column a little lower, so that a line over one doesn't run through it.
        y: (row - (ids.length - 1) / 2) * ROW + (Math.abs(at) % 2) * (ROW / 3),
      })
    )
  return { nodes: [...nodes.values()], edges: [...edges.values()], positions }
}

/** The things of a chain, and which lines of the picture are between them. */
export function partsOf(
  chain: ExploreChain,
  graph: ChainGraph
): { nodes: Set<string>; edges: Set<ChainEdge> } {
  const steps = new Set(
    chain.things.slice(1).map((t, n) => pairKey(chain.things[n].id, t.id))
  )
  return {
    nodes: new Set(chain.things.map((t) => t.id)),
    edges: new Set(
      graph.edges.filter((e) => steps.has(pairKey(e.source_id, e.target_id)))
    ),
  }
}

export const chainKey = (chain: ExploreChain) =>
  chain.things.map((t) => t.id).join(">")
