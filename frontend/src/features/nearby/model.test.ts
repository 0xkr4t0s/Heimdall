import { describe, expect, it } from "vitest"

import type { IncidentOut, JobOut } from "@/api/gen/types.gen"
import { imoOf, moverEntity, recordId } from "./add"
import {
  doubt,
  emptyText,
  hitsOf,
  meetingsOf,
  nearbyIncident,
  nearbyOverlay,
  questionOf,
  readNearby,
  sameQuestion,
  searchOf,
  searchOfJob,
  sourceLine,
  windowFault,
  windowOf,
  type NearbyColors,
} from "./model"
import { makeAnswer, makeHit, makeNews, makeSource, QUESTION } from "./testing"

const ms = Date.parse

describe("the question in the address", () => {
  it("keeps what can be understood and leaves out the rest", () => {
    expect(
      readNearby({
        at: "46.49, 30.76",
        km: 8,
        from: "2026-12-21T06:00:00Z",
        to: "soon",
        job: "",
        other: 1,
      })
    ).toEqual({
      at: "46.49, 30.76",
      km: 8,
      from: "2026-12-21T06:00:00.000Z",
    })
    expect(readNearby({ at: "Odesa", km: 101 })).toEqual({})
  })

  it("is asked only when it has a place and both times", () => {
    const whole = {
      at: "46.49, 30.76",
      from: "2026-12-21T06:00:00.000Z",
      to: "2026-12-21T12:00:00.000Z",
    }
    expect(questionOf(whole)).toEqual({
      point: { lat: 46.49, lon: 30.76 },
      radius_m: 5000,
      from: whole.from,
      to: whole.to,
    })
    expect(questionOf({ ...whole, to: undefined })).toBeNull()
    expect(questionOf({ ...whole, at: undefined })).toBeNull()
  })

  it("comes back whole from a job, unless that asked about an area", () => {
    const job = { id: "J", recipe: "nearby", input: { question: QUESTION } }
    const search = searchOfJob(job as unknown as JobOut)
    expect(search).toMatchObject({ at: "46.49, 30.76", km: 8, job: "J" })
    expect(sameQuestion(QUESTION, questionOf(search!)!)).toBe(true)
    expect(searchOf({ ...QUESTION, point: null })).toBeNull()
    expect(
      searchOfJob({ ...job, recipe: null } as unknown as JobOut)
    ).toBeNull()
  })

  it("knows a job that asked something else", () => {
    const mine = questionOf(searchOf(QUESTION)!)!
    expect(sameQuestion({ ...QUESTION, radius_m: 5000 }, mine)).toBe(false)
    // The server ends a window that reaches past now.
    expect(
      sameQuestion({ ...QUESTION, to: "2026-12-21T11:00:00Z" }, mine)
    ).toBe(true)
  })

  it("says what is wrong with a window", () => {
    const now = ms("2026-12-22T00:00:00Z")
    const day = 86_400_000
    expect(windowFault(null, now, now)).toMatch(/both times/)
    expect(windowFault(now, now - 1, now)).toMatch(/before the last/)
    expect(windowFault(now + 1, now + 2, now)).toMatch(/future/)
    expect(windowFault(now - 29 * day, now, now)).toMatch(/28 days/)
    expect(windowFault(now - 28 * day, now, now)).toBeNull()
  })
})

describe("the window for something that happened", () => {
  it("gives a moment an hour on each side and keeps a longer time", () => {
    const at = ms("2026-12-21T10:00:00Z")
    expect(windowOf([{ start: at, end: at }])).toEqual({
      from: "2026-12-21T09:00:00.000Z",
      to: "2026-12-21T11:00:00.000Z",
    })
    expect(
      windowOf([
        { start: at, end: at + 3_600_000 },
        { start: at + 7_200_000, end: at + 10_800_000 },
      ])
    ).toEqual({
      from: "2026-12-21T10:00:00.000Z",
      to: "2026-12-21T13:00:00.000Z",
    })
  })

  it("is left to the operator when the time is open or too long", () => {
    const at = ms("2026-12-21T10:00:00Z")
    expect(windowOf([])).toBeNull()
    expect(windowOf([{ start: null, end: at }])).toBeNull()
    expect(windowOf([{ start: at - 29 * 86_400_000, end: at }])).toBeNull()
  })

  const incident = (over: object) =>
    ({
      name: "Harbour fire",
      media: [],
      start_date: [],
      end_date: [],
      date: [],
      together: null,
      spread_m: null,
      ...over,
    }) as unknown as IncidentOut
  const located = (latitude: number, longitude: number) => ({
    locations: [{ latitude, longitude }],
    media: { best: { windows: [] } },
  })

  it("puts every location of an incident in the circle", () => {
    expect(
      nearbyIncident(
        incident({
          media: [located(46.4, 30.7), located(46.6, 30.9)],
          spread_m: 27_000,
          together: {
            best: [
              { start: "2026-12-21T08:00:00Z", end: "2026-12-21T11:00:00Z" },
            ],
          },
        })
      )
    ).toEqual({
      name: "Harbour fire",
      at: "46.50000, 30.80000",
      km: 27,
      from: "2026-12-21T08:00:00.000Z",
      to: "2026-12-21T11:00:00.000Z",
    })
  })

  it("falls back to an incident's stated days, and leaves an unknown place open", () => {
    expect(nearbyIncident(incident({ start_date: ["2026-12-21"] }))).toEqual({
      name: "Harbour fire",
      from: "2026-12-21T00:00:00.000Z",
      to: "2026-12-22T00:00:00.000Z",
    })
    expect(nearbyIncident(incident({ start_date: ["2026"] }))).toEqual({
      name: "Harbour fire",
    })
  })
})

describe("both answers as one list", () => {
  it("is by time with the undated last, and prefers what the job found", () => {
    const undated = makeHit({
      id: "media:1",
      from: null,
      to: "2026-12-01T00:00:00Z",
      time_basis: "undated",
    })
    const held = makeAnswer({
      hits: [undated, makeHit(), makeNews({ evidence_sha256: null })],
    })
    const job = makeAnswer({ hits: [makeNews()] })
    const hits = hitsOf(held, job)
    expect(hits.map((h) => h.id)).toEqual([
      "conflict:gdelt:77",
      "aircraft:508035",
      "media:1",
    ])
    expect(hits[0].evidence_sha256).not.toBeNull()
  })

  it("lists a pair both answers have once", () => {
    const pair = {
      pair: [
        { kind: "ship", identifier: "1", title: "A" },
        { kind: "ship", identifier: "2", title: "B" },
      ],
      from: "2026-12-21T08:00:00Z",
      still: true,
    }
    const one = makeAnswer({ meetings: [pair as never] })
    const other = makeAnswer({
      meetings: [{ ...pair, pair: [...pair.pair].reverse() } as never],
    })
    expect(meetingsOf(one, other)).toHaveLength(1)
  })
})

describe("in words", () => {
  it("says of a source what it has and what it leaves out", () => {
    expect(sourceLine(makeSource("s", "empty"))).toEqual({
      said: "Nothing found.",
      failed: false,
    })
    expect(
      sourceLine(makeSource("s", "failed", { message: "it could not be read" }))
    ).toEqual({ said: "Failed. It could not be read.", failed: true })
    expect(
      sourceLine(
        makeSource("s", "found", { hits: 200, more: 1300, too_vague: 2 })
      ).said
    ).toBe(
      "200 found. 1,300 farther away are left out. 2 left out because they are too inexact to place here."
    )
  })

  it("never calls a place empty when a source failed or is still being asked", () => {
    const empty = makeSource("a", "empty")
    expect(emptyText([empty])).toMatch(/^Nothing was found/)
    expect(emptyText([empty, makeSource("b", "failed")])).toMatch(
      /one source failed/
    )
    expect(emptyText([empty, makeSource("b", "incomplete")])).toMatch(
      /^Nothing found, but one source couldn't be read to the end/
    )
    expect(emptyText([empty, makeSource("b", "running")])).toMatch(/so far/)
  })

  it("says what isn't sure", () => {
    expect(doubt(makeHit())).toBeNull()
    expect(doubt(makeHit({ in_place: "maybe" }))).toMatch(/outside/)
    expect(doubt(makeNews())).toMatch(/elsewhere.*another time/)
  })
})

describe("on the map", () => {
  const colors = {
    aircraft: "a",
    conflict_event: "c",
    place: "p",
    ring: "ring",
  } as NearbyColors

  it("sets the unsure apart and draws one circle for reports of one town", () => {
    const { features } = nearbyOverlay(
      { point: [30.76, 46.49], radiusM: 8000 },
      [
        makeHit({ position_error_m: null }),
        makeNews(),
        makeNews({ id: "conflict:gdelt:78" }),
        makeHit({ id: "scene:1", kind: "satellite_scene" }),
      ],
      "aircraft:508035",
      colors
    )
    const dots = features.filter((f) => f.geometry.type === "Point")
    // The chosen one is on top.
    expect(dots.map((f) => f.properties?.key)).toEqual([
      "conflict:gdelt:77",
      "conflict:gdelt:78",
      "aircraft:508035",
    ])
    expect(dots[0].properties).toMatchObject({
      color: "ring",
      strokeColor: "c",
    })
    expect(dots[2].properties).toMatchObject({
      color: "a",
      strokeColor: "ring",
    })
    // The place and how exact the two reports are.
    expect(features).toHaveLength(dots.length + 2)
  })
})

describe("as entities", () => {
  it("takes only numbers the graph takes", () => {
    expect(imoOf(9074729)).toBe("9074729")
    expect(imoOf("IMO 9074729")).toBe("9074729")
    expect(imoOf(9074728)).toBeNull()
    expect(imoOf(undefined)).toBeNull()
    expect(
      moverEntity(
        makeHit({
          kind: "ship",
          details: { mmsi: 219000001, imo: 1, name: null, ship_type: 70 },
        })
      )
    ).toEqual({
      schema: "Vessel",
      properties: {
        mmsi: ["219000001"],
        name: ["Ship 219000001"],
        type: ["cargo ship"],
      },
    })
    expect(
      moverEntity(makeHit({ details: { icao24: "~2abcde" } })).properties
    ).not.toHaveProperty("icao24")
  })

  it("tells two visits of one aircraft apart, and one report from itself never", () => {
    expect(recordId(makeHit())).not.toBe(
      recordId(makeHit({ from: "2026-12-22T10:03:00Z" }))
    )
    expect(recordId(makeNews())).toBe(
      recordId(makeNews({ from: "2026-12-01T00:00:00Z" }))
    )
  })
})
