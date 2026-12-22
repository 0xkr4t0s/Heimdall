import { describe, expect, it } from "vitest"

import type {
  ExploreChain,
  ExploreLink,
  ExploreThing,
} from "@/api/gen/types.gen"
import {
  askOf,
  chainText,
  graphOfChains,
  partsOf,
  readConnections,
  resultText,
  searchOf,
  sentenceOf,
  sentenceText,
} from "./model"
import { chainOf, makeLink, thing } from "./testing"

const jane = thing("jane", "Jane Doe")
const quay = thing("quay", "Quay Ltd", "Company")
const omar = thing("omar", "Omar Roe")
const say = (link: Partial<ExploreLink>, a = jane, b: ExploreThing = quay) =>
  sentenceText(sentenceOf(makeLink(link), a, b))

describe("the address of a question (GRAPH-012)", () => {
  it("is found again from what was asked, unless it can't hold it (CORE-017)", () => {
    const search = {
      from: { ids: ["a"] },
      to: { ids: ["b"] },
      by: ["Ownership"],
      max: 3,
      longer: 1,
      hub: 50,
      through: ["t"],
      avoid: ["x"],
      within: true as const,
    }
    const asked = askOf(search, 10)!
    expect(searchOf(asked)).toEqual(search)
    expect(searchOf({ ...asked, shared: ["email"] })).toBeNull()
    expect(searchOf({ ...asked, avoid: { saved: "s" } })).toBeNull()
  })

  it("keeps what can be understood", () => {
    expect(
      readConnections({
        from: { ids: ["a"] },
        to: { find: { where: [{ type: { is: ["Person"] } }] } },
        max: 9,
        longer: 2,
        hub: "many",
        through: ["h", "h", 3],
        within: true,
        other: 1,
      })
    ).toEqual({
      from: { ids: ["a"] },
      to: { find: { where: [{ type: { is: ["Person"] } }] } },
      longer: 2,
      through: ["h"],
      within: true,
    })
    expect(readConnections({ from: { ids: [] }, to: "jane" })).toEqual({})
  })

  it("asks only once there is something to connect", () => {
    expect(askOf({}, 10)).toBeNull()
    expect(askOf({ from: { ids: ["a"] } }, 10)).toBeNull()
    // Several can be connected with each other.
    expect(askOf({ from: { ids: ["a", "b"] } }, 10)).toEqual({
      from: { ids: ["a", "b"] },
      max_links: 5,
      limit: 10,
    })
    expect(
      askOf(
        {
          from: { ids: ["a"] },
          to: { saved: "s" },
          avoid: ["x"],
          within: true,
        },
        10
      )
    ).toMatchObject({ avoid: { ids: ["x"] }, across: false })
  })
})

describe("a link as a sentence", () => {
  it("is said the way it runs", () => {
    expect(say({ label: "owns", forward: true })).toBe(
      "Jane Doe owns Quay Ltd."
    )
    expect(say({ label: "owns", forward: false }, quay, jane)).toBe(
      "Jane Doe owns Quay Ltd."
    )
  })

  it("reads as English for each kind", () => {
    expect(say({ label: "associated with", forward: null }, jane, omar)).toBe(
      "Jane Doe is associated with Omar Roe."
    )
    expect(say({ label: "same avatar as", forward: null }, jane, omar)).toBe(
      "Jane Doe has the same avatar as Omar Roe."
    )
    expect(say({ label: "Similar", forward: null })).toBe(
      "Jane Doe and Quay Ltd are linked by “Similar”."
    )
    expect(
      say({ kind: "property", name: "owner", label: "Owner", forward: false })
    ).toBe("Quay Ltd names Jane Doe as owner.")
    expect(say({ kind: "value", label: "E-Mail", value: "a@b.example" })).toBe(
      "Jane Doe and Quay Ltd have the same e-mail: a@b.example."
    )
    expect(say({ kind: "value", label: "IMO Number", value: "9" })).toContain(
      "the same IMO number: 9"
    )
    expect(
      say(
        { kind: "same", label: "same strong identifier" },
        jane,
        thing("j2", "J. Doe", "Person", { id: "c2", title: "Second case" })
      )
    ).toBe(
      "Jane Doe (Grain terminal fire) is the same as J. Doe (Second case): same strong identifier."
    )
  })

  it("adds what the relationship says of itself", () => {
    expect(
      say({ label: "owns", forward: true, values: { percentage: ["51"] } })
    ).toBe("Jane Doe owns Quay Ltd (percentage: 51).")
  })

  it("is copied with its sources and whole hashes", () => {
    const chain = chainOf(
      [jane, quay],
      [makeLink({ label: "owns", forward: true, evidence: ["ab12"] })]
    )
    expect(chainText(chain, () => "You")).toBe(
      "Jane Doe owns Quay Ltd. Source: You. Evidence (SHA-256): ab12."
    )
  })
})

describe("the picture", () => {
  const owns = (forward: boolean) => makeLink({ label: "owns", forward })
  const chain: ExploreChain = chainOf(
    [jane, quay, omar],
    [owns(true), owns(false)]
  )

  it("goes from one end to the other, with arrows the way links run", () => {
    const direct = chainOf([jane, omar], [makeLink({ label: "owns" })])
    const { nodes, edges, positions } = graphOfChains([direct, chain], true)
    expect(nodes.map((n) => [n.id, n.depth])).toEqual([
      ["jane", 0],
      ["omar", 0],
      ["quay", 1],
    ])
    expect(edges.map((e) => [e.source_id, e.target_id, e.directed])).toEqual([
      ["jane", "omar", false],
      ["jane", "quay", true],
      ["omar", "quay", true],
    ])
    const x = (id: string) => positions.get(id)!.x
    expect(x("jane")).toBeLessThan(x("quay"))
    // The other end is last, also of a shorter chain.
    expect(x("quay")).toBeLessThan(x("omar"))
  })

  it("goes on where the chain before ended when there is one set", () => {
    const eve = thing("eve", "Eve")
    const { positions } = graphOfChains(
      [chain, chainOf([omar, eve], [owns(true)])],
      false
    )
    expect(positions.get("eve")!.x).toBeGreaterThan(positions.get("omar")!.x)
  })

  it("draws no arrow when links run both ways, and a match dashed", () => {
    const both = chainOf([jane, quay], [owns(true)])
    both.links[0].push(makeLink({ label: "directs", forward: false }))
    const graph = graphOfChains([both], true)
    expect(graph.edges[0]).toMatchObject({ directed: false, label: "owns +1" })
    const match = chainOf([jane, omar], [makeLink({ kind: "same" })])
    expect(graphOfChains([match], true).edges[0].dashed).toBe(true)
  })

  it("knows the parts of one chain, whichever way a line was drawn", () => {
    const eve = thing("eve", "Eve")
    const graph = graphOfChains(
      [chain, chainOf([eve, quay, omar], [owns(true), owns(false)])],
      true
    )
    const { nodes, edges } = partsOf(chain, graph)
    expect([...nodes]).toEqual(["jane", "quay", "omar"])
    expect(edges.size).toBe(2)
  })
})

it("never says more than was looked at", () => {
  const none = {
    chains: [],
    total: 0,
    more: false,
    from: 1,
    to: 1,
    both: 0,
    in_both: [],
    searched: 5,
    stopped: null,
    hubs: [],
    hubs_total: 0,
  }
  expect(resultText(none)).toBe("No chain of up to 5 links")
  expect(resultText({ ...none, stopped: "size", searched: 2 })).toBe(
    "No chain found yet"
  )
})
