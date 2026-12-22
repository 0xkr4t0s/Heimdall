import { describe, expect, it } from "vitest"

import type { GraphNode } from "@/api/gen/types.gen"
import { graphOfSet, mergeGraphs, schemaLabel, sinceFor } from "./model"

const n = (id: string, depth: number): GraphNode => ({
  id,
  case_id: "c",
  schema: "Person",
  caption: id,
  fingerprint: null,
  merged_into: null,
  created_at: "",
  updated_at: "",
  depth,
})
const e = (s: string, t: string) => ({
  source_id: s,
  target_id: t,
  rel_entity_id: null,
  schema: "UserAccount",
  prop: "owner",
  directed: true,
})

describe("graph model", () => {
  it("draws a set as its members and the links between them (GRAPH-011)", () => {
    const parts = [
      { nodes: [n("a", 0), n("b", 1)], edges: [e("a", "b")], truncated: false },
      { nodes: [n("c", 0), n("x", 1)], edges: [e("c", "x")], truncated: false },
    ]
    const view = mergeGraphs([graphOfSet(parts, ["a", "b", "c"])])
    expect(view.nodes.map((x) => x.id)).toEqual(["a", "b", "c"])
    expect(view.edges).toEqual([e("a", "b")])
  })

  it("merges expansions, keeping each node's nearest depth and only drawable edges", () => {
    const view = mergeGraphs([
      { nodes: [n("a", 0), n("b", 1)], edges: [e("a", "b")], truncated: false },
      {
        nodes: [n("b", 0), n("c", 1)],
        edges: [e("a", "b"), e("c", "x")],
        truncated: true,
      },
    ])
    expect(view.nodes.map((x) => [x.id, x.depth])).toEqual([
      ["a", 0],
      ["b", 0],
      ["c", 1],
    ])
    expect(view.edges).toHaveLength(1)
    expect(view.truncated).toBe(true)
  })

  it("names schemata and time presets for people", () => {
    expect(schemaLabel("UserAccount")).toBe("User account")
    expect(schemaLabel("HdIpAddress")).toBe("IP address")
    expect(schemaLabel("HdWebResult")).toBe("Web result")
    const now = new Date("2026-10-11T12:00:00Z")
    expect(sinceFor("any", now)).toBeUndefined()
    expect(sinceFor("7d", now)).toBe("2026-10-04T12:00:00.000Z")
  })
})
