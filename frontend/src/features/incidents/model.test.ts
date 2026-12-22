import { beforeEach, describe, expect, it } from "vitest"

import { writePreference } from "@/lib/preferences"
import {
  apartText,
  groupNear,
  numbersLabel,
  placesOf,
  placesText,
  statedLines,
  togetherText,
} from "./model"
import { makeIncident, makeItem, makeLocation } from "./testing"

beforeEach(() => writePreference("time-display", "utc"))

const A = "2026-10-01T10:00:00Z"
const B = "2026-10-01T12:00:00Z"
const place = { locations: [makeLocation()] }
const one = makeItem("a", "one.jpg", A, place)
const two = makeItem("b", "two.jpg", B, place)
const three = makeItem("c", "three.jpg", B)

describe("MV-019 the incident model", () => {
  it("numbers every confirmed location by its item", () => {
    const twice = makeItem("b", "two.jpg", B, {
      locations: [makeLocation(), makeLocation({ entity_id: "geo-2" })],
    })
    expect(
      placesOf([three, twice]).map((p) => [p.number, p.location.entity_id])
    ).toEqual([
      [2, "geo-1"],
      [2, "geo-2"],
    ])
  })

  it("groups the markers that would hide each other", () => {
    const points = [
      { x: 0, y: 0 },
      { x: 100, y: 0 },
      { x: 10, y: 10 },
      { x: 125, y: 0 },
      { x: 130, y: 0 },
    ]
    expect(groupNear(points, 30)).toEqual([[0, 2], [1, 3], [4]])
    expect(groupNear([], 30)).toEqual([])
    expect(numbersLabel([3, 1, 3])).toBe("1, 3")
    expect(numbersLabel([5, 4, 3, 2, 1])).toBe("1, 2 +3")
  })

  it("says how many are located and how far apart", () => {
    const text = (media: (typeof one)[], spread_m: number | null) =>
      placesText(makeIncident({ media, spread_m }))
    expect(text([three], null)).toBe("None has a confirmed location yet.")
    expect(text([one], null)).toBe("It has a confirmed location.")
    expect(text([one, three], null)).toBe("1 of 2 has a confirmed location.")
    expect(text([one, two], 0)).toBe(
      "Both have a confirmed location, at the same spot."
    )
    expect(text([one, two, three], 1112)).toBe(
      "2 of 3 have a confirmed location, up to 1.1 km apart."
    )
  })

  it("says whether they can be from one moment", () => {
    const by = [{ start: null, end: A }]
    const text = (best: typeof by, firm: typeof by) =>
      togetherText(
        makeIncident({ media: [one, two], together: { best, firm } })
      )
    expect(togetherText(makeIncident({ media: [one] }))).toBeNull()
    expect(text(by, by)).toBe(
      "Both can be from the same moment, by 1 Oct 2026, 10:00:00 UTC."
    )
    expect(text([], by)).toBe(
      "They can be from the same moment only if a low-trust date is wrong."
    )
    expect(text([], [])).toBe("They can't all be from the same moment.")
  })

  it("names the items one can't share a moment with", () => {
    const media = [
      one,
      two,
      { ...three, apart_from: [one.media.sha256, two.media.sha256] },
    ]
    expect(apartText(one, media)).toBeNull()
    expect(apartText(media[2]!, media)).toBe(
      "Can't be from the same moment as 1 or 2"
    )
  })

  it("repeats what the event itself states", () => {
    expect(statedLines(makeIncident())).toEqual([])
    expect(
      statedLines(
        makeIncident({
          start_date: ["2026-10"],
          end_date: ["2026-10-03"],
          location: ["Pier 4"],
        })
      )
    ).toEqual(["Stated date: 2026-10 to 2026-10-03", "Stated place: Pier 4"])
    expect(
      statedLines(makeIncident({ date: ["2026-10-01"], start_date: ["2026"] }))
    ).toEqual(["Stated date: 2026-10-01; from 2026"])
  })
})
