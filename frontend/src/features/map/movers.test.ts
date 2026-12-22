import { describe, expect, it } from "vitest"

import { makeFix, makeTrack } from "./testing"
import {
  aircraftMover,
  aircraftTrack,
  boxesOf,
  factsText,
  heldFor,
  lastFix,
  legs,
  lineOf,
  methodText,
  moverFeatures,
  placeAt,
  trackFeatures,
} from "./movers"

const T = Date.parse("2026-12-22T08:00:00Z")
const MIN = 60_000
const keeping = { retention_days: 90, sample_s: 300 }
const colors = { mover: "black", selected: "blue", area: "grey", ring: "white" }
const position = {
  icao24: "4ca87c",
  registration: "EI-DVM",
  type_code: "A320",
  military: false,
  ts: "2026-12-22T08:00:00Z",
  lat: 53.4,
  lon: -6.2,
  alt_baro_ft: 34000,
  gs_kt: 451.6,
  track_deg: 90,
  on_ground: false,
  callsign: "EIN12",
  squawk: null,
  method: "adsb_icao",
  source: "adsb.lol",
}

describe("what moves (GEO-001, GEO-003)", () => {
  it("names an aircraft by its callsign, else its registration, else its address", () => {
    expect(aircraftMover(position)).toMatchObject({
      key: "aircraft:4ca87c",
      name: "EIN12",
      about: "EI-DVM, A320, address 4CA87C",
      fix: { t: T, heading: 90, altFt: 34000 },
    })
    const bare = { ...position, callsign: null, type_code: null }
    expect(aircraftMover(bare)).toMatchObject({
      name: "EI-DVM",
      about: "address 4CA87C",
    })
    const never = aircraftTrack({
      kind: "aircraft",
      id: "4ca87c",
      from: position.ts,
      to: position.ts,
      aircraft: null,
      points: [],
      sampled: false,
      truncated: false,
    })
    expect(never).toMatchObject({ name: "4CA87C", about: "", fixes: [] })
  })

  it("puts a track at its last received position, never in between", () => {
    const track = makeTrack([
      makeFix(T, { lat: 50 }),
      makeFix(T + 2 * MIN, { lat: 51 }),
    ])
    expect(placeAt(track, T - 1, keeping)).toBeNull()
    expect(placeAt(track, T, keeping)?.fix.lat).toBe(50)
    expect(placeAt(track, T + 2 * MIN - 1, keeping)?.fix.lat).toBe(50)
    expect(placeAt(track, T + 2 * MIN, keeping)?.fix.lat).toBe(51)
    // Five minutes without a newer one, and nobody knows.
    expect(placeAt(track, T + 7 * MIN, keeping)?.fix.lat).toBe(51)
    expect(placeAt(track, T + 7 * MIN + 1, keeping)).toBeNull()
    expect(lastFix(track.fixes, Infinity)?.lat).toBe(51)
    expect(lastFix([], T)).toBeNull()
  })

  it("holds a position longer where they are stored less often", () => {
    const fix = makeFix(T)
    expect(heldFor(fix, false, keeping, T)).toBe(5 * MIN)
    expect(heldFor(fix, true, keeping, T)).toBe(10 * MIN)
    expect(heldFor(fix, false, keeping, T + 91 * 86_400_000)).toBe(10 * MIN)
    // Parked aircraft are stored every ten minutes.
    expect(heldFor(makeFix(T, { still: true }), false, keeping, T)).toBe(
      12 * MIN
    )
  })

  it("breaks a track where nothing was heard", () => {
    const times = [0, 1, 2, 40, 41, 90]
    const track = makeTrack(times.map((m) => makeFix(T + m * MIN)))
    expect(legs(track, keeping).map((l) => l.length)).toEqual([3, 2, 1])
  })

  it("draws what lies after the slider's moment faint, and joins the two", () => {
    const track = makeTrack(
      [0, 1, 2, 3].map((m) => makeFix(T + m * MIN, { lon: m }))
    )
    const window = { from: T, to: T + 10 * MIN, at: T + 1.5 * MIN }
    const drawn = trackFeatures([track], window, null, colors, keeping)
    expect(
      drawn.map((f) => [
        f.geometry.type === "LineString" &&
          f.geometry.coordinates.map(([lon]) => lon),
        f.properties?.lineOpacity,
      ])
    ).toEqual([
      [[1, 2, 3], 0.3],
      [[0, 1], 0.75],
    ])
    const now = trackFeatures([track], null, track.key, colors, keeping)
    expect(now).toHaveLength(1)
    expect(now[0].properties).toMatchObject({
      key: "aircraft:4ca87c",
      color: "blue",
      lineOpacity: 1,
    })
  })

  it("draws very long tracks with fewer points, each stretch to its end", () => {
    const track = makeTrack(
      Array.from({ length: 70_000 }, (_, i) => makeFix(T + i * 1000))
    )
    const [line] = trackFeatures([track], null, null, colors, keeping)
    const { coordinates } = line.geometry as GeoJSON.LineString
    expect(coordinates.length).toBeLessThan(30_000)
    expect(coordinates.length).toBeGreaterThan(20_000)
  })

  it("goes on past the date line instead of round the world", () => {
    const over = [179, -179, -178, 179.5].map((lon) => makeFix(T, { lon }))
    expect(lineOf(over).map(([lon]) => lon)).toEqual([179, 181, 182, 179.5])
  })

  it("names the watched ones and draws the selected one on top", () => {
    const [a, b, c] = ["a", "b", "c"].map((id) => ({
      ...aircraftMover({ ...position, icao24: id, callsign: id }),
      key: id,
    }))
    c.fix.heading = null
    const drawn = moverFeatures(
      [a, b, c],
      new Map([["b", "The jet"]]),
      "a",
      colors
    )
    expect(drawn.map((f) => f.properties)).toEqual([
      { key: "c", mover: "unknown", heading: 0, color: "black" },
      {
        key: "b",
        mover: "aircraft",
        heading: 90,
        color: "black",
        label: "The jet",
      },
      { key: "a", mover: "aircraft", heading: 90, color: "blue", label: "a" },
    ])
  })

  it("asks for what the map shows, in two boxes over the date line", () => {
    expect(boxesOf([-10, 40, 10, 60])).toEqual(["-10,40,10,60"])
    expect(boxesOf([170, -20, 200, 0])).toEqual([
      "170,-20,180,0",
      "-180,-20,-160,0",
    ])
    // Panned once round the world.
    expect(boxesOf([350, 40, 370, 60])).toEqual(["-10,40,10,60"])
    expect(boxesOf([-300, -95, 300, 95])).toEqual(["-180,-90,180,90"])
  })

  it("says how high and fast, and when a position isn't the aircraft's own", () => {
    expect(factsText(makeFix(T))).toBe("EIN12, 34,000 ft, 452 kt")
    expect(
      factsText(makeFix(T, { callsign: null, still: true, speedKt: null }))
    ).toBe("On the ground")
    expect(methodText(makeFix(T))).toBeNull()
    expect(methodText(makeFix(T, { method: "mlat" }))).toMatch(/timing/)
    expect(methodText(makeFix(T, { method: "tisb_other" }))).toMatch(/radar/)
  })
})
