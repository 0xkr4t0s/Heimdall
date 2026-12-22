import { beforeEach, describe, expect, it } from "vitest"

import { writePreference } from "@/lib/preferences"
import {
  bands,
  claimText,
  domainOf,
  estimateText,
  firmText,
  marks,
  ticks,
  type Domain,
} from "./model"
import { makeClaim, makeEstimate, makeMedia } from "./testing"

const at = (iso: string) => Date.parse(iso)
/** 1 to 11 October: one day is 10%. */
const DAYS: Domain = [at("2026-10-01T00:00:00Z"), at("2026-10-11T00:00:00Z")]

beforeEach(() => writePreference("time-display", "utc"))

describe("MV-018 the shared axis", () => {
  it("covers the estimates and used claims, not what was set aside or only compared", () => {
    const item = makeMedia({
      best: makeEstimate("2026-10-02T00:00:00Z", "2026-10-04T00:00:00Z"),
      claims: [
        makeClaim({ windows: [{ start: null, end: "2026-10-12T00:00:00Z" }] }),
        makeClaim({
          used: false,
          windows: [{ start: null, end: "2009-01-01T00:00:00Z" }],
        }),
        makeClaim({
          relation: "reference",
          windows: [
            { start: "2019-06-01T00:00:00Z", end: "2019-07-01T00:00:00Z" },
          ],
        }),
      ],
    })
    // Ten days and 4% on each side.
    expect(domainOf([item])).toEqual([
      at("2026-10-01T14:24:00Z"),
      at("2026-10-12T09:36:00Z"),
    ])
    expect(domainOf([])).toBeNull()
  })

  it("has a width even when everything happened at one moment", () => {
    const moment = "2026-10-02T12:00:00Z"
    const item = makeMedia({ best: makeEstimate(moment, moment), claims: [] })
    const [from, to] = domainOf([item])!
    expect(to - from).toBe(20 * 60_000)
  })

  it("draws existed-by claims at their end, windows as spans, far ones as an arrow", () => {
    const draw = (
      relation: "before" | "within",
      ...windows: [string | null, string | null][]
    ) =>
      marks(
        makeClaim({
          relation,
          windows: windows.map(([start, end]) => ({ start, end })),
        }),
        DAYS
      )
    expect(draw("before", [null, "2026-10-06T00:00:00Z"])).toEqual([
      { shape: "point", at: 50 },
    ])
    expect(
      draw("within", ["2026-10-02T00:00:00Z", "2026-10-04T00:00:00Z"])
    ).toEqual([{ shape: "span", from: 10, to: 30 }])
    // Open ends run to the edge of the axis, and a few minutes are a point.
    expect(draw("within", ["2026-10-10T00:00:00Z", null])).toEqual([
      { shape: "span", from: 90, to: 100 },
    ])
    expect(
      draw("within", ["2026-10-06T00:00:00Z", "2026-10-06T00:10:00Z"])[0]
    ).toMatchObject({ shape: "point" })
    expect(
      draw(
        "within",
        ["2009-01-01T00:00:00Z", "2009-01-02T00:00:00Z"],
        ["2010-01-01T00:00:00Z", "2010-01-02T00:00:00Z"],
        ["2030-01-01T00:00:00Z", "2030-01-02T00:00:00Z"]
      )
    ).toEqual([
      { shape: "outside", side: "before" },
      { shape: "outside", side: "after" },
    ])
  })

  it("draws a one-sided window at its known end where claims share a lane", () => {
    const clue = (start: string | null, end: string | null) =>
      marks(
        makeClaim({ relation: "within", windows: [{ start, end }] }),
        DAYS,
        true
      )
    expect(clue("2026-10-02T00:00:00Z", null)).toEqual([
      { shape: "point", at: 10 },
    ])
    expect(clue(null, "2026-10-03T00:00:00Z")).toEqual([
      { shape: "point", at: 20 },
    ])
    expect(clue("2026-10-02T00:00:00Z", "2026-10-04T00:00:00Z")).toEqual([
      { shape: "span", from: 10, to: 30 },
    ])
  })

  it("keeps an estimate without a start open to the left", () => {
    expect(bands(makeEstimate(null, "2026-10-03T00:00:00Z"), DAYS)).toEqual([
      { from: 0, to: 20, open: true },
    ])
  })

  it("labels round moments at every scale", () => {
    const labels = (from: string, to: string) =>
      ticks([at(from), at(to)], 7, true).map((t) => t.label)
    expect(labels("2026-10-01T22:10:00Z", "2026-10-02T03:00:00Z")).toEqual([
      "23:00",
      "2 Oct",
      "01:00",
      "02:00",
      "03:00",
    ])
    expect(labels("2026-09-29T12:00:00Z", "2026-10-03T12:00:00Z")).toEqual([
      "30 Sept",
      "1 Oct",
      "2 Oct",
      "3 Oct",
    ])
    expect(labels("2026-01-15T00:00:00Z", "2026-05-02T00:00:00Z")).toEqual([
      "Feb 2026",
      "Mar 2026",
      "Apr 2026",
      "May 2026",
    ])
    expect(labels("2011-05-01T00:00:00Z", "2026-10-01T00:00:00Z")).toEqual([
      "2015",
      "2020",
      "2025",
    ])
  })

  it("never puts more labels on the axis than it was asked for, or none", () => {
    for (let minutes = 20; minutes < 60 * 24 * 365 * 60; minutes *= 1.7) {
      const from = at("2026-03-28T13:37:00Z")
      const count = ticks([from, from + minutes * 60_000], 7, false).length
      expect(count, `${minutes} minutes`).toBeGreaterThan(0)
      expect(count, `${minutes} minutes`).toBeLessThanOrEqual(8)
    }
  })
})

describe("MV-018 in words", () => {
  it("says what the estimate leaves", () => {
    expect(estimateText(makeEstimate(null, "2026-10-03T08:31:00Z"))).toBe(
      "Made by 3 Oct 2026, 08:31:00 UTC"
    )
    expect(
      estimateText(makeEstimate("2026-10-01T09:00:00Z", "2026-10-01T09:20:00Z"))
    ).toBe("Made between 1 Oct 2026, 09:00:00 UTC and 1 Oct 2026, 09:20:00 UTC")
    expect(
      estimateText({
        ...makeEstimate("2026-10-01T09:00:00Z", "2026-10-02T09:20:00Z"),
        windows: [
          { start: "2026-10-01T09:00:00Z", end: "2026-10-01T09:20:00Z" },
          { start: "2026-10-02T09:00:00Z", end: "2026-10-02T09:20:00Z" },
        ],
      })
    ).toMatch(/, in one of 2 windows$/)
  })

  it("never shifts a clock reading that has no time zone", () => {
    writePreference("time-display", "local")
    const file = { kind: "file_metadata", relation: "at" } as const
    expect(
      claimText(
        makeClaim({ ...file, stated: "2026-10-03T14:05:00", zone: "unknown" })
      )
    ).toBe("Made at 3 Oct 2026, 14:05:00, time zone not given")
    writePreference("time-display", "utc")
    expect(
      claimText(
        makeClaim({
          ...file,
          stated: "2026-10-03T14:05:00+02:00",
          zone: "explicit",
        })
      )
    ).toBe("Made at 3 Oct 2026, 12:05:00 UTC")
    expect(
      claimText(
        makeClaim({
          ...file,
          stated: "2026-10-03T14:05:00+00:00",
          zone: "assumed_utc",
        })
      )
    ).toBe("Made at 3 Oct 2026, 14:05:00 UTC, read as UTC")
  })

  it("words each kind of claim", () => {
    expect(
      claimText(makeClaim({ kind: "first_seen", stated: "2026-10-02" }))
    ).toBe("Existed by 2 Oct 2026")
    expect(
      claimText(
        makeClaim({
          kind: "imagery",
          relation: "reference",
          stated: "2024-06",
        })
      )
    ).toBe("Dated June 2024")
    expect(
      claimText(
        makeClaim({
          kind: "sun_window",
          relation: "within",
          stated:
            "No match between 2026-10-01T00:00:00Z and 2026-10-03T00:00:00Z",
          windows: [],
        })
      )
    ).toBe(
      "No match between 1 Oct 2026, 00:00:00 UTC and 3 Oct 2026, 00:00:00 UTC"
    )
    expect(
      claimText(
        makeClaim({
          kind: "scene_clue",
          relation: "within",
          stated: null,
          windows: [{ start: "2026-09-20T00:00:00Z", end: null }],
        })
      )
    ).toBe("Made after 20 Sept 2026, 00:00:00 UTC")
  })

  it("names the firm estimate only where low-trust claims changed something", () => {
    const best = makeEstimate(null, "2026-10-01T00:00:00Z")
    const firm = makeEstimate(null, "2026-10-03T00:00:00Z")
    expect(firmText(makeMedia({ best, firm: best }))).toBeNull()
    expect(firmText(makeMedia({ best, firm }))).toBe(
      "Made by 3 Oct 2026, 00:00:00 UTC"
    )
  })
})
