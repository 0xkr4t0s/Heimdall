import { describe, expect, it } from "vitest"

import { changesOf } from "@/features/monitors/model"
import {
  changeTaken,
  changeText,
  changesOffered,
  mayBeByRule,
  readSource,
  reasonText,
  sourcesFor,
  sourcesOfField,
  startsText,
  textFields,
  unsettled,
  usedUp,
  usualRecipe,
  usualTake,
  whenText,
  withoutFields,
} from "./model"
import {
  RDAP_KIND,
  RECIPES,
  RULE_KINDS,
  SEARCH_KIND,
  makeAlert,
  makeMonitor,
  makeRule,
  makeStart,
} from "./testing"

describe("what a rule takes from an alert (CORE-016)", () => {
  it("offers a monitor's own fields, and only shared ones for any monitor", () => {
    const own = sourcesFor(RULE_KINDS, makeMonitor())
    expect(own).toEqual([
      ...RULE_KINDS.sources,
      "values.canonical_url",
      "input.query",
    ])
    const any = sourcesFor(RULE_KINDS, undefined)
    expect(any).toContain("values.ldh_name")
    expect(any.some((s) => s.startsWith("input."))).toBe(false)
  })

  it("keeps a file's hash for fields that want one", () => {
    const { sources } = RULE_KINDS
    expect(sourcesOfField("evidence_sha256", sources)).toEqual([
      "evidence_sha256",
      "photo_sha256",
    ])
    expect(sourcesOfField("domain", sources)).toEqual(["host", "title", "url"])
  })

  it("reads values as the server does", () => {
    const [none, page] = changesOf(makeAlert())
    expect(readSource("host", page)).toBe("news.example")
    expect(readSource("host", none)).toBeNull()
    expect(readSource("host", { ...page, url: "not an address" })).toBeNull()
    expect(readSource("title", { ...page, title: "  " })).toBeNull()
    expect(readSource("values.canonical_url", page)).toBe(
      "https://news.example:8443/fire"
    )
    const listed = { ...page, values: { nameservers: ["a"] } }
    expect(readSource("values.nameservers", listed)).toBeNull()
    expect(readSource("input.query", page, { query: " fire " })).toBe("fire")
  })

  it("takes the first change that has every value", () => {
    const alert = makeAlert()
    expect(changeTaken(alert, ["new"], ["host"])?.title).toBe(
      "Fire at the harbour"
    )
    expect(changeTaken(alert, ["new"], ["title"])?.title).toBe("No address")
    expect(changeTaken(alert, ["changed"], ["title"])).toBeUndefined()
  })

  it("fills in the usual source, for one field", () => {
    const search = sourcesFor(RULE_KINDS, makeMonitor())
    const rdap = sourcesFor(
      RULE_KINDS,
      makeMonitor({ adapter: "ti_rdap", input: { domain: "a.example" } })
    )
    expect(usualTake(["domain"], search)).toEqual({ domain: "host" })
    expect(usualTake(["domain"], rdap)).toEqual({ domain: "values.ldh_name" })
    expect(usualTake(["url", "evidence_sha256"], search)).toEqual({
      url: "url",
    })
    expect(usualTake(["username"], search)).toEqual({})
    expect(usualTake(["taken_at"], ["url", "values.acquired_at"])).toEqual({
      taken_at: "values.acquired_at",
    })
    expect(usualRecipe([...RECIPES].reverse(), rdap)?.name).toBe("domain_pivot")
    expect(usualRecipe([], rdap)).toBeUndefined()
  })

  it("tells text fields from choices and numbers", () => {
    const [domain, video] = RECIPES
    expect(textFields(domain.input_schema)).toEqual(["domain"])
    expect(textFields(video.input_schema)).toEqual(["url", "evidence_sha256"])
    expect(
      Object.keys(
        withoutFields(video.input_schema, ["url", "engines"])
          .properties as object
      )
    ).toEqual(["evidence_sha256", "frames"])
  })
})

describe("a rule in words", () => {
  it("says when it starts and what", () => {
    const rule = makeRule()
    expect(whenText(rule)).toBe("When Harbour news finds something new")
    expect(startsText(rule)).toBe(
      "start Domain pivot with the site in its web address"
    )
    const any = makeRule({
      monitor_id: null,
      monitor_name: null,
      changes: ["changed", "gone"],
      action: "agent",
      recipe: null,
      take: { subject_sha256: "evidence_sha256" },
    })
    expect(whenText(any)).toBe(
      "When any monitor of the case sees a change or misses something it knew"
    )
    expect(startsText(any)).toBe(
      "start Geolocation agent with the file saved from it"
    )
  })

  it("offers only what a monitor can report", () => {
    expect(changesOffered([SEARCH_KIND])).toEqual(["new"])
    expect(changesOffered([SEARCH_KIND, RDAP_KIND])).toEqual(["new", "changed"])
    expect(changesOffered([])).toEqual(["new", "changed", "gone"])
    expect(changeText("gone", "pages")).toBe("Pages that are gone")
  })

  it("knows when a rule's day is used up", () => {
    expect(usedUp(makeRule())).toBe(false)
    expect(usedUp(makeRule({ today_starts: 5 }))).toBe(true)
    expect(usedUp(makeRule({ today_usd: 4.01 }))).toBe(true)
    // 0.1 + 0.2 is a hair over 0.3.
    expect(
      usedUp(makeRule({ today_usd: 0.1, run_usd: 0.2, day_usd: 0.3 }))
    ).toBe(false)
  })

  it("names what an alert lacked", () => {
    const why = (reason: string) =>
      reasonText(makeStart({ outcome: "skipped", reason }))
    expect(why("the alert has no values.ldh_name")).toBe(
      "Nothing started: the alert doesn't have its domain name"
    )
    expect(why("its limit of 5 a day is reached (UTC)")).toBe(
      "Nothing started: its limit of 5 a day is reached (UTC)"
    )
  })

  it("looks again only while something can still change", () => {
    const alert = makeAlert()
    const at = (minutes: number) => Date.parse(alert.ts) + minutes * 60_000
    expect(unsettled(alert, [], at(1))).toBe(true)
    expect(unsettled(alert, [], at(6))).toBe(false)
    expect(unsettled(alert, [makeStart()], at(1))).toBe(false)
    const running = makeStart({ job_status: "running" })
    expect(unsettled(alert, [running], at(60))).toBe(true)
  })

  it("doesn't ask about jobs no rule starts", () => {
    expect(mayBeByRule("domain_pivot")).toBe(true)
    expect(mayBeByRule("monitor")).toBe(false)
    expect(mayBeByRule(null)).toBe(false)
  })
})
