import { describe, expect, it } from "vitest"

import type { ExploreTest } from "@/api/gen/types.gen"
import {
  autoColumns,
  hasTest,
  invert,
  isTest,
  namedIds,
  nextSort,
  openedSet,
  placeOf,
  readSearch,
  relationsOf,
  setOf,
  testText,
  toggleTest,
  valueTest,
  valueText,
  type Words,
} from "./model"
import { makeItem, vocabulary } from "./testing"

const words: Words = {
  prop: (p) =>
    vocabulary.properties.find((x) => x.name === p)?.label ?? `?${p}`,
  kind: (p) => vocabulary.properties.find((x) => x.name === p)?.kind,
  source: (s) => (s === "ti_rdap" ? "Domain registration" : s),
  caseTitle: (id) => (id === "c1" ? "Harbour" : undefined),
  entity: (id) => (id === "e1" ? "Jane Doe" : undefined),
  set: (id) => (id === "s1" ? "“Owners”" : undefined),
}

describe("a search as an address (GRAPH-011)", () => {
  it("keeps what it understands and drops the rest", () => {
    const where: ExploreTest[] = [
      { type: { is: ["Person"], exact: true } },
      { value: { props: ["birthDate"], from: "1980", maybe: true } },
      { not: { linked: { to: { saved: "s1" }, by: ["Ownership"] } } },
      { any: [{ mark: ["checked"] }, { in: { ids: ["e1"] } }] },
    ]
    expect(
      readSearch({
        where: [...where, null, "x", { type: "Person" }, { value: null }],
        of: "links",
        columns: ["email", 3],
        sort: [{ by: { field: "caption" } }, { by: { field: "nonsense" } }],
        counts: [{ by: { prop: "country" } }, { by: 1 }],
        view: "map",
        set: "s1",
        other: 1,
      })
    ).toEqual({
      where,
      of: "links",
      columns: ["email"],
      sort: [{ by: { field: "caption" } }],
      counts: [{ by: { prop: "country" } }],
      view: "map",
      set: "s1",
    })
    expect(readSearch({ where: "x", columns: 1, sort: {}, of: "x" })).toEqual(
      {}
    )
  })

  // Dropping them would show more than the saved set holds.
  it("keeps sets with an open start, and those run from something", () => {
    const start = { in: { start: { is: ["Person"] } } }
    const run = {
      in: { run: { set: { saved: "s1" }, from: { ids: ["e1"] } } },
    }
    expect([start, run].map((t) => isTest(t))).toEqual([true, true])
    expect([start, run].map((t) => testText(t, words))).toEqual([
      "In a start still to be chosen (Person)",
      "In the set “Owners”, started from Jane Doe",
    ])
    expect(namedIds([start, run], words.kind)).toEqual({
      ids: ["e1"],
      saved: ["s1"],
    })
    expect(isTest({ in: { run: { set: { saved: "s1" } } } })).toBe(false)
  })

  it("refuses shapes that couldn't be put into words", () => {
    for (const bad of [
      {},
      { type: { is: ["Person"] }, mark: ["checked"] },
      { mark: ["nonsense"] },
      { linked: { to: { ids: [1] } } },
      { linked: { direction: "up" } },
      { value: { is: "Russia" } },
      { value: { first_seen: { from: 1 } } },
      { value: { nonsense: 1 } },
      { in: { find: { where: [{}] } } },
    ])
      expect(isTest(bad), JSON.stringify(bad)).toBe(false)
    let deep: unknown = { mark: ["checked"] }
    for (let n = 0; n < 5000; n++) deep = { not: deep }
    expect(isTest(deep)).toBe(false)
  })

  it("limits a search to its case", () => {
    expect(setOf({ where: [{ mark: ["checked"] }] }, "c1")).toEqual({
      find: { where: [{ case: ["c1"] }, { mark: ["checked"] }] },
    })
    expect(setOf({ of: "links" })).toEqual({ find: { of: "links", where: [] } })
  })

  it("adds a test once and takes it away again, whatever the order of its keys", () => {
    const test: ExploreTest = { type: { is: ["Person"], exact: true } }
    const same = { type: { exact: true, is: ["Person"] } } as ExploreTest
    const one = toggleTest(undefined, test)
    expect(hasTest(one, same)).toBe(true)
    expect(toggleTest(one, same)).toEqual([])
    expect(invert(invert(test))).toEqual(test)
  })
})

describe("saved sets", () => {
  const base = { id: "s1", columns: ["email"], sort: [], case_id: null }
  it("opens a search as its filters and a list as itself", () => {
    const set = {
      find: { where: [{ case: ["c1"] }, { mark: ["checked" as const] }] },
    }
    expect(openedSet({ ...base, case_id: "c1", set }, "c1")).toEqual({
      where: [{ mark: ["checked"] }],
      columns: ["email"],
      set: "s1",
    })
    expect(openedSet({ ...base, set: null }, "c1").where).toEqual([
      { in: { saved: "s1" } },
    ])
  })
  it("keeps a case's set to its case when it is opened over all cases", () => {
    expect(openedSet({ ...base, case_id: "c1", set: null }).where).toEqual([
      { case: ["c1"] },
      { in: { saved: "s1" } },
    ])
  })
})

describe("values", () => {
  const value = {
    value: "ru",
    cut: false,
    entity: null,
    sources: [],
    evidence: [],
  }
  it("finds a value again: by itself, by its entity, or by its start when cut", () => {
    expect(valueTest("country", value)).toEqual({
      value: { props: ["country"], is: ["ru"] },
    })
    expect(
      valueTest("owner", {
        ...value,
        value: "old-id",
        entity: { id: "e1", caption: "Jane", schema: "Person" },
      })
    ).toEqual({ value: { props: ["owner"], is: ["e1"] } })
    expect(valueTest("notes", { ...value, value: "abc", cut: true })).toEqual({
      value: { props: ["notes"], starts_with: "abc" },
    })
  })
  it("names countries", () => {
    expect(valueText("country", "ru")).toBe("Russia")
    expect(valueText("country", "suhh")).toBe("suhh")
    expect(valueText("string", "ru")).toBe("ru")
  })
})

it("sorts up, then down, then as before", () => {
  const by = { field: "caption" as const }
  const up = nextSort(undefined, by)
  const down = nextSort(up, by)
  expect(up).toEqual([{ by }])
  expect(down).toEqual([{ by, desc: true }])
  expect(nextSort(down, by)).toBeUndefined()
  expect(nextSort(down, { prop: "email" })).toEqual([{ by: { prop: "email" } }])
})

it("shows the columns that fit the one type searched for", () => {
  expect(autoColumns([{ type: { is: ["Person"] } }], vocabulary)).toEqual([
    "country",
    "birthDate",
  ])
  expect(
    autoColumns([{ type: { is: ["Person", "Company"] } }], vocabulary)
  ).toEqual([])
  expect(autoColumns(undefined, vocabulary)).toEqual([])
})

it("offers only the links that things of a type can have", () => {
  const of = (...types: string[]) =>
    relationsOf(vocabulary, types).map((r) => r.by)
  // A person can own something and hold an account; an account is only held.
  expect(of("Person")).toEqual(["UserAccount:owner", "Ownership"])
  expect(of("UserAccount")).toEqual(["UserAccount:owner"])
  expect(relationsOf(vocabulary, ["Person"])[1]).toMatchObject({
    from: "Owner",
    to: "Asset",
    directed: true,
  })
})

describe("filters in words", () => {
  const cases: [ExploreTest, string][] = [
    [{ type: { is: ["Person", "Company"] } }, "Person or Company"],
    [{ case: ["c1", "c2"] }, "Case: Harbour or a deleted case"],
    [{ mark: ["not_checked"] }, "Not checked"],
    [{ value: { props: ["country"], is: ["ru"] } }, "Country: Russia"],
    [{ value: { props: ["owner"], is: ["e1"] } }, "Owner: Jane Doe"],
    [{ value: { props: ["email"] } }, "Has Email"],
    [{ value: { sources: ["ti_rdap"] } }, "From Domain registration"],
    [
      { value: { props: ["email"], contains: "x", sources: ["operator"] } },
      "Email: contains “x”, from operator",
    ],
    [
      {
        value: { props: ["birthDate"], from: "1980", to: "1990", maybe: true },
      },
      "Birth date: 1980 to 1990, or maybe",
    ],
    [
      { value: { first_seen: { from: "2026-12-01" } } },
      "First seen from 2026-12-01",
    ],
    [{ in: { saved: "s1" } }, "In the set “Owners”"],
    [{ in: { saved: "zz" } }, "In the set that is gone"],
    [
      { linked: { to: { ids: ["e1"] }, by: ["Ownership"], at_least: 2 } },
      "Linked to at least 2 of Jane Doe by Ownership",
    ],
    [
      {
        linked: { to: { ids: ["e1", "e2", "e3"] }, by: ["UserAccount:owner"] },
      },
      "Linked to 3 chosen entities by Owner (User account)",
    ],
    [
      { not: { linked: { to: { find: { where: [{ mark: ["checked"] }] } } } } },
      "Not: Linked to (Checked by you)",
    ],
    [{ linked: {} }, "Linked to anything"],
  ]
  it.each(cases)("%j", (test, text) => expect(testText(test, words)).toBe(text))

  it("asks for the names it needs, also inside other sets", () => {
    const where: ExploreTest[] = [
      { value: { props: ["owner"], is: ["e1"] } },
      { value: { props: ["country"], is: ["ru"] } },
      {
        not: {
          linked: { to: { find: { where: [{ in: { saved: "s1" } }] } } },
        },
      },
      { linked: { to: { ids: ["e2"] } } },
      { linked: { to: { ids: ["a", "b", "c"] } } },
    ]
    expect(namedIds(where, words.kind)).toEqual({
      ids: ["e1", "e2"],
      saved: ["s1"],
    })
  })
})

it("places only what has one position", () => {
  const at = (latitude: string[], longitude: string[]) =>
    placeOf(
      makeItem("e1", "Quay", "Address", { values: { latitude, longitude } })
    )
  expect(at(["53.5"], ["9.9"])).toMatchObject({
    latitude: 53.5,
    longitude: 9.9,
  })
  expect(at(["53.5", "53.6"], ["9.9"])).toBeNull()
  expect(at(["north"], ["9.9"])).toBeNull()
  expect(at(["95"], ["9.9"])).toBeNull()
  expect(at([""], ["9.9"])).toBeNull()
})
