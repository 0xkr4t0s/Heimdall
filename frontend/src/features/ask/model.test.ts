import { describe, expect, it } from "vitest"

import type { ExploreTest } from "@/api/gen/types.gen"
import type { Words } from "@/features/explore/model"
import { makeCase } from "@/test/msw"
import {
  connectionsSearch,
  costText,
  explorerSearch,
  formOf,
  foundText,
  fromConnections,
  fromExplorer,
  fromForm,
  graphOf,
  inputOf,
  namesSaved,
  readStep,
  sameConnections,
  sameSearch,
  stepParam,
  stepText,
  withStep,
} from "./model"
import { makeQuestion, makeStep } from "./testing"

const CASE = makeCase().id
const person: ExploreTest = { type: { is: ["Person"] } }
const russian: ExploreTest = { value: { props: ["country"], is: ["ru"] } }
const inCase: ExploreTest = { case: [CASE] }
const people = { find: { where: [person] } }

const one = makeQuestion()
const all = makeQuestion({
  everywhere: true,
  cases: [],
  left_out: [{ id: "C9", title: "Private", policy: "local_only" }],
})
const wall: ExploreTest = { not: { case: ["C9"] } }

const words: Words = {
  prop: (name) => (name === "country" ? "Country" : name),
  kind: (prop) => (prop === "country" ? "country" : undefined),
  source: (name) => name,
  caseTitle: () => "Port",
  entity: (id) => (id === "e1" ? "Anna Lind" : undefined),
  set: () => undefined,
}

describe("a step in the Explorer (AI-015)", () => {
  it("opens as it was asked, and goes back with what was changed", () => {
    const step = makeStep({
      input: {
        set: people,
        columns: ["country"],
        sort: [{ by: { field: "caption" } }],
        limit: 5,
        cursor: "next",
      },
    })
    const opened = explorerSearch(step, one)!
    expect(opened).toEqual({
      where: [person],
      columns: ["country"],
      sort: [{ by: { field: "caption" } }],
    })
    expect(sameSearch(opened, { ...opened, view: "map" })).toBe(true)
    const changed = { ...opened, where: [person, russian] }
    expect(sameSearch(opened, changed)).toBe(false)
    // Without the page it was on, which belongs to the old search.
    expect(fromExplorer(step, one, changed)).toEqual({
      set: { find: { where: [person, russian] } },
      columns: ["country"],
      sort: [{ by: { field: "caption" } }],
      limit: 5,
    })
  })

  it("is held to the question's cases, and sent back without that", () => {
    const step = makeStep({
      input: { set: { find: { where: [inCase, person] } } },
    })
    // In a case, the Explorer holds to it by itself.
    expect(explorerSearch(step, one)).toEqual({ where: [person] })
    const everywhere = explorerSearch(makeStep(), all)!
    expect(everywhere).toEqual({ where: [wall, person] })
    expect(
      fromExplorer(makeStep(), all, { where: [wall, person, russian] })
    ).toEqual({ set: { find: { where: [person, russian] } } })
    const two = makeQuestion({
      cases: [
        { id: "C1", title: "Port" },
        { id: "C9", title: "Private" },
      ],
      left_out: [{ id: "C9", title: "Private", policy: "local_only" }],
    })
    expect(explorerSearch(makeStep(), two)).toEqual({
      where: [{ case: ["C1"] }, person],
    })
  })

  it("keeps named entities and relationships what they were", () => {
    const ids = makeStep({ input: { set: { ids: ["e1", "e2"] } } })
    const opened = explorerSearch(ids, one)!
    expect(opened).toEqual({ where: [{ in: { ids: ["e1", "e2"] } }] })
    expect(fromExplorer(ids, one, opened)).toEqual(ids.input)
    const links = makeStep({
      input: { set: { find: { of: "links", where: [person] } } },
    })
    const search = explorerSearch(links, one)!
    expect(search.of).toBe("links")
    expect(fromExplorer(links, one, search)).toEqual(links.input)
  })

  it("counts beside what the Explorer always counts", () => {
    const by = [{ by: { field: "type" } }, { by: { prop: "country" } }]
    const step = makeStep({ tool: "count", input: { set: people, by } })
    const opened = explorerSearch(step, one)!
    expect(opened.counts).toEqual([{ by: { prop: "country" } }])
    expect(fromExplorer(step, one, opened)).toEqual({ set: people, by })
    expect(fromExplorer(step, one, { where: [person] })).toEqual({
      set: people,
      by: [{ by: { field: "type" } }],
    })
    const ranked = makeStep({
      tool: "most_connected",
      input: { set: people, by: ["Ownership"], limit: 3 },
    })
    expect(fromExplorer(ranked, one, { where: [russian] })).toEqual({
      set: { find: { where: [russian] } },
      by: ["Ownership"],
      limit: 3,
    })
  })

  it("doesn't open what can't be read", () => {
    expect(explorerSearch(makeStep({ input: { set: 1 } }), one)).toBeNull()
    expect(explorerSearch(makeStep({ tool: "timeline" }), one)).toBeNull()
  })

  it("knows a saved set, which a question can't use, but not a value of that name", () => {
    expect(namesSaved({ where: [{ not: { in: { saved: "S" } } }] })).toBe(true)
    expect(namesSaved({ where: [{ value: { is: ["saved"] } }] })).toBe(false)
  })
})

describe("a step on the Connections screen", () => {
  const step = makeStep({
    tool: "find_chains",
    input: {
      from: { ids: ["e1"] },
      to: people,
      max_links: 4,
      longer: 1,
      shared: ["email"],
      avoid: { find: { where: [russian] } },
      limit: 10,
    },
  })

  it("opens held to the case, and goes back with what the screen doesn't show", () => {
    const opened = connectionsSearch(step, one)!
    expect(opened).toEqual({
      from: { ids: ["e1"] },
      to: { find: { where: [inCase, person] } },
      max: 4,
      longer: 1,
      within: true,
    })
    expect(fromConnections(step, one, opened)).toEqual(step.input)
    const changed = { ...opened, max: 6 }
    expect(sameConnections(opened, changed)).toBe(false)
    expect(fromConnections(step, one, changed)).toEqual({
      ...step.input,
      max_links: 6,
    })
  })

  it("takes over whether other cases count, when that was changed", () => {
    const opened = connectionsSearch(step, all)!
    expect(opened.within).toBeUndefined()
    expect(opened.to).toEqual({ find: { where: [wall, person] } })
    expect(
      fromConnections(step, all, { ...opened, within: true })
    ).toMatchObject({ across: false, to: people })
  })

  it("needs both ends when the first is one entity", () => {
    expect(fromConnections(step, one, { from: { ids: ["e1"] } })).toBeNull()
  })
})

describe("a step on the graph", () => {
  const row = (id: string, caseId: string) => ({ id, case: { id: caseId } })
  const found = (...items: unknown[]) =>
    graphOf(makeStep({ result: { items, total: 9 } }), 2)
  it("opens the entities of one case only", () => {
    expect(found(row("a", "C1"), row("b", "C1"), row("c", "C1"))).toEqual({
      caseId: "C1",
      ids: ["a", "b"],
    })
    expect(found(row("a", "C1"), { left_out: 4 })?.ids).toEqual(["a"])
    expect(found(row("a", "C1"), row("b", "C2"))).toBeNull()
    expect(found()).toBeNull()
  })
})

describe("the address of a step", () => {
  it("is read back, and anything else is left out", () => {
    const ref = { questionId: "01K6QUESTION", seq: 12 }
    expect(readStep(stepParam(ref))).toEqual(ref)
    for (const wrong of ["", "x", "x.", "../a.1", 3, null])
      expect(readStep(wrong)).toBeNull()
    const read = withStep(() => ({ a: 1 }))
    expect(read({ step: "Q1.2" })).toEqual({ a: 1, step: "Q1.2" })
    expect(read({ step: "nonsense" })).toEqual({ a: 1 })
  })
})

describe("a step in words", () => {
  const text = (tool: string, input: Record<string, unknown>) =>
    stepText(makeStep({ tool, input }), words)
  it("says what was looked for", () => {
    expect(text("find", { set: { find: { where: [person, russian] } } })).toBe(
      "Find Person; Country: Russia"
    )
    expect(text("find", { set: { find: { of: "links" } } })).toBe(
      "Find every relationship"
    )
    expect(
      text("count", {
        set: people,
        by: [
          { by: { prop: "country" } },
          { by: { field: "first_seen" }, per: "month" },
        ],
      })
    ).toBe("Count Person, by country, first seen (per month)")
    expect(text("find_chains", { from: { ids: ["e1"] }, to: people })).toBe(
      "How Anna Lind is connected to Person"
    )
    expect(text("look_at", { entity_id: "e1", at: "2026-05-01" })).toBe(
      "Everything about Anna Lind, as it was on 2026-05-01"
    )
    expect(text("search_text", { text: "crane", kinds: ["note"] })).toBe(
      "Search notes for “crane”"
    )
    expect(
      text("nearby", { point: { lat: 56, lon: 12.6 }, radius_m: 2000 })
    ).toBe("What else was within 2 km of 56, 12.6")
  })

  it("reads a query that is still the model's text", () => {
    const waiting = { query: JSON.stringify({ set: people }) }
    expect(inputOf({ input: waiting })).toEqual({ set: people })
    expect(text("find", waiting)).toBe("Find Person")
    expect(text("find", { query: "{broken" })).toBe(
      "Find something that can't be read"
    )
  })

  it("says what came of it, and never none for a search that stopped", () => {
    const found = (tool: string, result: Record<string, unknown>) =>
      foundText(makeStep({ tool, result }))
    expect(found("find", { total: 1200 })).toBe("1,200 found")
    expect(found("find_chains", { total: 0, stopped: "time" })).toBe(
      "None found yet, the search stopped early"
    )
    expect(found("find_chains", { total: 0, stopped: null, searched: 4 })).toBe(
      "No chain of up to 4 links"
    )
    expect(
      found("search_text", { hits: [{ id: "a" }, { left_out: 9 }], more: true })
    ).toBe("More than 10 found")
    expect(found("read_evidence", { not_read: "x" })).toBe(
      "Its text couldn't be read"
    )
    const sources = (state: string) => [{ title: "Ships", state }]
    expect(found("nearby", { hits: [], sources: sources("empty") })).toBe(
      "0 found"
    )
    expect(found("nearby", { hits: [], sources: sources("failed") })).toBe(
      "None found, but not every source was read"
    )
    expect(foundText(makeStep({ result: null, error: "no" }))).toBe(
      "Didn't work"
    )
    expect(foundText(makeStep({ result: null }))).toBeNull()
  })
})

describe("a step's own form", () => {
  it("changes only what was touched", () => {
    const step = makeStep({
      tool: "nearby",
      input: {
        point: { lat: 56, lon: 12.6 },
        from: "2026-12-20T08:00:30Z",
        to: "2026-12-20T10:00:00Z",
        together: { within_m: 500, minutes: 10 },
      },
    })
    const form = formOf(step)
    expect(form).toMatchObject({
      "point.lat": "56",
      radius_m: "",
      from: "2026-12-20T08:00",
    })
    expect(
      fromForm(step, { ...form, radius_m: "2000", to: "2026-12-20T11:00" })
    ).toEqual({ ...step.input, radius_m: 2000, to: "2026-12-20T11:00:00Z" })
    expect(step.input).not.toHaveProperty("radius_m")
  })

  it("leaves out a field that was emptied", () => {
    const step = makeStep({
      tool: "timeline",
      input: { case_id: "C1", from: "2026-05-01" },
    })
    expect(fromForm(step, { from: "", to: "2026-06-01" })).toEqual({
      case_id: "C1",
      to: "2026-06-01",
    })
  })
})

describe("what a question cost", () => {
  const cost = (more: object) => costText({ ...one.cost, ...more })
  it("is said in dollars, or in tokens without a price", () => {
    expect(cost({})).toBe("$0.050")
    expect(cost({ cost_micros: 1_234_000, unpriced_calls: 1 })).toBe(
      "$1.23 and 1 call without a price"
    )
    expect(cost({ cost_micros: 0, unpriced_calls: 3 })).toBe(
      "9,700 tokens, price not set"
    )
    expect(cost({ calls: 0 })).toBeNull()
  })
})
