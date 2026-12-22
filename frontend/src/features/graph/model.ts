import type {
  GraphEdge,
  GraphNode,
  GraphOut,
  ProposalOut,
} from "@/api/gen/types.gen"

// GRAPH-005: the graph view shows one base graph (the case, or one entity's neighbourhood) plus the
// neighbourhoods the operator expanded, merged into one set of nodes and edges.

export type GraphView = {
  nodes: GraphNode[]
  edges: GraphEdge[]
  truncated: boolean
}

export function edgeKey(
  e: Pick<
    GraphEdge,
    "source_id" | "target_id" | "rel_entity_id" | "prop" | "schema"
  >
): string {
  return `${e.source_id}>${e.target_id}:${e.rel_entity_id ?? e.prop ?? e.schema}`
}

/** Merges graph responses; a node keeps the smallest depth it was seen at. */
export function mergeGraphs(parts: (GraphOut | undefined)[]): GraphView {
  const nodes = new Map<string, GraphNode>()
  const edges = new Map<string, GraphEdge>()
  let truncated = false
  for (const part of parts) {
    if (!part) continue
    truncated ||= part.truncated
    for (const n of part.nodes) {
      const seen = nodes.get(n.id)
      if (!seen || n.depth < seen.depth) nodes.set(n.id, n)
    }
    for (const e of part.edges) edges.set(edgeKey(e), e)
  }
  // An expansion can bring an edge to a node another filter left out; draw only edges with both ends.
  const drawn = [...edges.values()].filter(
    (e) => nodes.has(e.source_id) && nodes.has(e.target_id)
  )
  return { nodes: [...nodes.values()], edges: drawn, truncated }
}

/** The entities of a set and the links between them, from each one's own neighbourhood. */
export function graphOfSet(
  parts: (GraphOut | undefined)[],
  ids: string[]
): GraphOut {
  const members = new Set(ids)
  const { nodes, edges, truncated } = mergeGraphs(parts)
  return {
    nodes: nodes.filter((n) => members.has(n.id)),
    // mergeGraphs drops those with an end that isn't drawn.
    edges,
    truncated,
  }
}

/** How many values wait in Proposals for each entity that is already in the graph. */
export function uncheckedValues(
  proposals: ProposalOut[] | undefined,
  nodes: GraphNode[]
): Map<string, number> {
  const shown = new Set(nodes.map((n) => n.id))
  const counts = new Map<string, number>()
  for (const p of proposals ?? [])
    if (p.entity_live && shown.has(p.entity_id))
      counts.set(
        p.entity_id,
        (counts.get(p.entity_id) ?? 0) + p.statements.length
      )
  return counts
}

/** "UserAccount" → "User account", "HdIpAddress" → "IP address" (by the words, not FtM labels). */
export function schemaLabel(schema: string): string {
  const special: Record<string, string> = {
    HdIpAddress: "IP address",
    HdDnsRecord: "DNS record",
    HdCertificate: "TLS certificate",
    HyperText: "Web page",
  }
  if (special[schema]) return special[schema]
  const words = schema
    .replace(/^Hd(?=[A-Z])/, "")
    .replace(/([a-z])([A-Z])/g, "$1 $2")
    .toLowerCase()
  return words.charAt(0).toUpperCase() + words.slice(1)
}

/** "rawProp" → "Raw prop" for property names in the side panel. */
export function propLabel(prop: string): string {
  const words = prop.replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase()
  return words.charAt(0).toUpperCase() + words.slice(1)
}

// Node colours by family, from the chart tokens (docs/12-ui-design.md §7).
const FAMILIES: [string, string[]][] = [
  [
    "--chart-1",
    ["Person", "LegalEntity", "Company", "Organization", "PublicBody"],
  ],
  ["--chart-2", ["UserAccount", "HdBreach", "Email", "Phone"]],
  [
    "--chart-3",
    [
      "HdDomain",
      "HdIpAddress",
      "HdCertificate",
      "HdDnsRecord",
      "HdOnionService",
    ],
  ],
  [
    "--chart-4",
    [
      "Document",
      "Image",
      "Video",
      "Audio",
      "HyperText",
      "HdWebResult",
      "HdMediaFrame",
    ],
  ],
]

export function schemaToken(schema: string): string {
  for (const [token, schemata] of FAMILIES)
    if (schemata.includes(schema)) return token
  return "--chart-5"
}

/** Entities the graph opens at once from the Explorer: each asks for its links on its own. */
export const MAX_GRAPH_IDS = 100

export type SincePreset = "any" | "1d" | "7d" | "30d"

export const SINCE_PRESETS: { value: SincePreset; label: string }[] = [
  { value: "any", label: "Any time" },
  { value: "1d", label: "Last 24 hours" },
  { value: "7d", label: "Last 7 days" },
  { value: "30d", label: "Last 30 days" },
]

const DAYS: Record<Exclude<SincePreset, "any">, number> = {
  "1d": 1,
  "7d": 7,
  "30d": 30,
}

/** The `since` query value for a preset, counted back from `now`. */
export function sinceFor(preset: SincePreset, now: Date): string | undefined {
  if (preset === "any") return undefined
  return new Date(now.getTime() - DAYS[preset] * 86_400_000).toISOString()
}
