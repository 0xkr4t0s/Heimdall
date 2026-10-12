import * as React from "react"
import cytoscape from "cytoscape"

import type { GraphEdge, GraphNode } from "@/api/gen/types.gen"
import { edgeKey, propLabel, schemaLabel, schemaToken } from "./model"

// The graph canvas (GRAPH-005). Cytoscape draws on a canvas, so its styles read the theme's CSS
// variables at runtime and are re-applied when the theme changes (docs/12-ui-design.md §7).
// Clicking a node selects it; double-clicking expands its neighbours.

type Props = {
  nodes: GraphNode[]
  edges: GraphEdge[]
  selected: string | null
  onSelect: (id: string | null) => void
  onExpand: (id: string) => void
}

let probe: CanvasRenderingContext2D | null | undefined

/** Cytoscape can't parse oklch(); paint the colour on a 1×1 canvas and read back its RGB. */
function resolveColor(value: string, fallback: string): string {
  if (probe === undefined) {
    try {
      probe = document
        .createElement("canvas")
        .getContext("2d", { willReadFrequently: true })
    } catch {
      probe = null
    }
  }
  if (!probe || !value) return fallback
  probe.clearRect(0, 0, 1, 1)
  probe.fillStyle = fallback
  probe.fillStyle = value
  probe.fillRect(0, 0, 1, 1)
  const [r, g, b] = probe.getImageData(0, 0, 1, 1).data
  return `rgb(${r}, ${g}, ${b})`
}

function token(name: string, fallback: string): string {
  const raw = getComputedStyle(document.documentElement)
    .getPropertyValue(name)
    .trim()
  return resolveColor(raw, fallback)
}

function stylesheet(): cytoscape.StylesheetJson {
  const fg = token("--foreground", "#1f2933")
  const muted = token("--muted-foreground", "#5f6b7a")
  const canvas = token("--canvas", "#fcfcfc")
  const ring = token("--ring", "#3d66d6")
  const border = token("--border", "#d5dbe1")
  const families = Object.fromEntries(
    ["--chart-1", "--chart-2", "--chart-3", "--chart-4", "--chart-5"].map(
      (t) => [t, token(t, "#5f6b7a")]
    )
  )
  return [
    {
      selector: "node",
      style: {
        "background-color": (n: cytoscape.NodeSingular) =>
          families[n.data("token") as string],
        label: "data(label)",
        color: fg,
        "font-family": "Instrument Sans Variable, system-ui, sans-serif",
        "font-size": 11,
        "text-valign": "bottom",
        "text-margin-y": 4,
        "text-wrap": "ellipsis",
        "text-max-width": "140px",
        "text-outline-color": canvas,
        "text-outline-width": 2,
        width: 22,
        height: 22,
        "border-width": 2,
        "border-color": canvas,
      },
    },
    { selector: "node[depth = 0]", style: { width: 28, height: 28 } },
    {
      selector: "node:selected",
      style: { "border-color": ring, "border-width": 3 },
    },
    {
      selector: "edge",
      style: {
        width: 1.5,
        "line-color": border,
        "target-arrow-color": border,
        "curve-style": "bezier",
        label: "data(label)",
        "font-size": 9,
        color: muted,
        "text-rotation": "autorotate",
        "text-outline-color": canvas,
        "text-outline-width": 2,
      },
    },
    {
      selector: "edge[?directed]",
      style: { "target-arrow-shape": "triangle", "arrow-scale": 0.8 },
    },
  ]
}

function nodeData(n: GraphNode) {
  return {
    id: n.id,
    label: n.caption || schemaLabel(n.schema),
    token: schemaToken(n.schema),
    depth: n.depth,
  }
}

function edgeData(e: GraphEdge) {
  return {
    id: edgeKey(e),
    source: e.source_id,
    target: e.target_id,
    label: e.prop ? propLabel(e.prop) : schemaLabel(e.schema),
    directed: e.directed,
  }
}

const reducedMotion = () =>
  window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false

export function CytoscapeView({
  nodes,
  edges,
  selected,
  onSelect,
  onExpand,
}: Props) {
  const container = React.useRef<HTMLDivElement>(null)
  const cy = React.useRef<cytoscape.Core | null>(null)
  const layout = React.useRef<cytoscape.Layouts | null>(null)
  const handlers = React.useRef({ onSelect, onExpand })
  React.useEffect(() => {
    handlers.current = { onSelect, onExpand }
  })

  React.useEffect(() => {
    const instance = cytoscape({
      container: container.current,
      style: stylesheet(),
      minZoom: 0.2,
      maxZoom: 1.6,
      selectionType: "single",
      boxSelectionEnabled: false,
    })
    instance.on("tap", "node", (e) => handlers.current.onSelect(e.target.id()))
    instance.on("tap", (e) => {
      if (e.target === instance) handlers.current.onSelect(null)
    })
    instance.on("dbltap", "node", (e) =>
      handlers.current.onExpand(e.target.id())
    )
    cy.current = instance
    // Theme switches toggle .dark on <html>: restyle from the new tokens.
    const observer = new MutationObserver(() => instance.style(stylesheet()))
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class"],
    })
    // The canvas narrows when the entity panel opens: tell Cytoscape, but keep the zoom and pan.
    // Re-fitting here would move the node between the two taps of a double-click.
    const resized = new ResizeObserver(() => instance.resize())
    if (container.current) resized.observe(container.current)
    return () => {
      resized.disconnect()
      observer.disconnect()
      layout.current?.stop()
      instance.destroy()
      cy.current = null
    }
  }, [])

  // Add what's new, drop what's gone, and lay out again around the nodes already placed. A new
  // node starts next to a placed neighbour (an expansion grows from the node expanded), and the
  // first load starts from random positions: cose can't separate nodes stacked on one point.
  React.useEffect(() => {
    const instance = cy.current
    if (!instance) return
    const nodeIds = new Set(nodes.map((n) => n.id))
    const edgeIds = new Set(edges.map(edgeKey))
    const fresh = instance.nodes().length === 0
    let changed = false
    instance.batch(() => {
      const gone = instance
        .elements()
        .filter((el) =>
          el.isNode() ? !nodeIds.has(el.id()) : !edgeIds.has(el.id())
        )
      changed = gone.nonempty()
      gone.remove()
      const placed = new Map(
        instance.nodes().map((n) => [n.id(), { ...n.position() }])
      )
      const near = (id: string) => {
        for (const e of edges) {
          const other =
            e.source_id === id
              ? e.target_id
              : e.target_id === id
                ? e.source_id
                : null
          const at = other ? placed.get(other) : undefined
          if (at) return at
        }
        return { x: 0, y: 0 }
      }
      for (const n of nodes) {
        const el = instance.getElementById(n.id)
        if (el.nonempty()) {
          el.data(nodeData(n))
          continue
        }
        const at = near(n.id)
        const position = {
          x: at.x + (Math.random() - 0.5) * 120,
          y: at.y + (Math.random() - 0.5) * 120,
        }
        instance.add({ group: "nodes", data: nodeData(n), position })
        changed = true
      }
      for (const e of edges)
        if (instance.getElementById(edgeKey(e)).empty()) {
          instance.add({ group: "edges", data: edgeData(e) })
          changed = true
        }
    })
    if (!changed || instance.nodes().length === 0) return
    // One layout at a time: two running together both write positions.
    layout.current?.stop()
    layout.current = instance.layout({
      name: "cose",
      animate: !fresh && !reducedMotion(),
      animationDuration: 300,
      randomize: fresh,
      fit: true,
      padding: 40,
      nodeDimensionsIncludeLabels: true,
      nodeRepulsion: () => 40000,
      idealEdgeLength: () => 110,
      componentSpacing: 90,
    } as cytoscape.LayoutOptions)
    layout.current.run()
  }, [nodes, edges])

  React.useEffect(() => {
    const instance = cy.current
    if (!instance) return
    instance.$(":selected").unselect()
    if (selected) instance.getElementById(selected).select()
  }, [selected, nodes])

  return (
    <div
      ref={container}
      role="img"
      aria-label={`Graph of ${nodes.length} entities and ${edges.length} links. Double-click an entity to expand it.`}
      className="h-full min-h-[420px] w-full"
    />
  )
}
