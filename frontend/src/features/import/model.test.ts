import { describe, expect, it } from "vitest"

import type { ExploreVocabulary, TableMapping } from "@/api/gen/types.gen"
import {
  addThing,
  addValue,
  changeThing,
  changeType,
  countries,
  fileKind,
  isComplete,
  Model,
  removeThing,
  setColumnRead,
  setGather,
  setValue,
} from "./model"

const type = (
  name: string,
  kind_of: string[],
  link: ExploreVocabulary["types"][number]["link"] = null
) => ({
  name,
  label: name,
  plural: name,
  kind_of,
  is_abstract: false,
  featured: [],
  link,
})
const prop = (name: string, of: string, kind: string, range?: string) => ({
  name,
  label: name,
  of,
  kind,
  range: range ?? null,
})
const model = new Model({
  types: [
    type("Person", ["LegalEntity", "Thing"]),
    type("Company", ["LegalEntity", "Asset", "Thing"]),
    type("Ownership", ["Interval"], {
      from: "owner",
      to: "asset",
      directed: true,
    }),
  ],
  properties: [
    prop("name", "Thing", "name"),
    prop("birthDate", "Person", "date"),
    prop("owner", "Ownership", "entity", "LegalEntity"),
    prop("asset", "Ownership", "entity", "Asset"),
    prop("startDate", "Interval", "date"),
  ],
})
const none: TableMapping = { things: [], columns: {}, blanks: null }

describe("the import form (GRAPH-009)", () => {
  it("joins a new link to the things that fit its ends", () => {
    let mapping = addThing(none, "Company", model)
    mapping = addThing(mapping, "Person", model)
    mapping = addThing(mapping, "Person", model)
    mapping = addThing(mapping, "Ownership", model)
    expect(mapping.things.map((t) => t.key)).toEqual([
      "company",
      "person",
      "person 2",
      "ownership",
    ])
    // The company could own itself; the asset has to be the company.
    expect(mapping.things[3].props.asset).toBeUndefined()
    mapping = changeThing(mapping, "ownership", (t) => ({
      ...t,
      props: { owner: [{ thing: "person" }], asset: [{ thing: "company" }] },
    }))
    expect(isComplete(mapping)).toBe(true)

    // A person can't be owned, so the link loses that end; the name goes with the type.
    const changed = changeType(mapping, "company", "Person", model)
    expect(changed.things[0].key).toBe("person 3")
    expect(changed.things[3].props).toEqual({ owner: [{ thing: "person" }] })

    expect(removeThing(mapping, "person").things[2].props).toEqual({
      asset: [{ thing: "company" }],
    })
  })

  it("keeps only what the thing still says", () => {
    let mapping = addThing(none, "Person", model)
    mapping = changeThing(mapping, "person", (t) => ({
      ...addValue(addValue(t, "name", { column: "A" }), "birthDate", {
        column: "B",
      }),
      same_by: ["A", "B"],
    }))
    const [thing] = mapping.things
    expect(setValue(thing, "birthDate", 0, null).same_by).toEqual(["A"])
    expect(changeType(mapping, "person", "Company", model).things[0]).toEqual({
      key: "company",
      schema: "Company",
      props: { name: [{ column: "A" }] },
      same_by: ["A"],
      gather: null,
    })
  })

  it("lets the rows give the dates of a link that stands for many", () => {
    const link = {
      key: "l",
      schema: "Ownership",
      same_by: ["A"],
      props: { startDate: [{ column: "A" }], owner: [{ thing: "x" }] },
    }
    const gathered = setGather(link, { date: "A" })
    expect(gathered.props).toEqual({ owner: [{ thing: "x" }] })
    expect(gathered.same_by).toEqual([])
  })

  it("forgets a column nothing is said about", () => {
    const said = setColumnRead(none, "A", { dates: "dmy", split: ";" })
    expect(said.columns).toEqual({ A: { dates: "dmy", split: ";" } })
    const less = setColumnRead(said, "A", { dates: null })
    expect(setColumnRead(less, "A", { split: null }).columns).toEqual({})
  })

  it("knows a file by its name, then by its type", () => {
    const kind = (original_name: string | null, mime: string) =>
      fileKind({ original_name, mime })
    expect(kind("a.CSV", "text/plain")).toBe("table")
    expect(kind("a.ftm.json", "application/json")).toBe("stream")
    expect(kind(null, "text/csv")).toBe("table")
    expect(kind("a.png", "image/png")).toBeNull()
  })

  it("names today's countries only", () => {
    const all = new Map(countries().map((c) => [c.code, c.name]))
    expect(all.get("gb")).toBe("United Kingdom")
    expect([all.has("dd"), all.has("su"), all.has("zz")]).toEqual([
      false,
      false,
      false,
    ])
    expect(all.size).toBeGreaterThan(230)
  })
})
