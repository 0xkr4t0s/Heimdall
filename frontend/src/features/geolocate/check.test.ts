import { describe, expect, it } from "vitest"

import type {
  CandidateView,
  CheckMarkView,
  ClueView,
  EvidenceOut,
} from "@/api/gen/types.gen"
import { makeEvidence } from "@/test/msw"
import {
  closeUp,
  comparedFrame,
  comparedRegions,
  distanceM,
  nextUnmarked,
  NOTHING_CHECKED,
  offersFor,
  placeClues,
  rejectReason,
  savedCheck,
  toSave,
  type Mark,
  type PlaceCheck,
} from "./check"
import type { Bbox } from "./model"

const clue = (id: string, over: Partial<ClueView> = {}) =>
  ({
    id,
    summary: `Clue ${id}`,
    status: "accepted",
    bbox: null,
    ...over,
  }) as ClueView
const candidate = (over: Partial<CandidateView> = {}) =>
  ({
    id: "K1",
    geom: { type: "Point", coordinates: [10, 50] },
    radius_m: 100,
    supports: [],
    contradicts: [],
    ...over,
  }) as CandidateView
const mark = (verdict: Mark["verdict"], against: string | null = "quay") => ({
  verdict,
  against,
})

describe("the clues of a place (UI-008)", () => {
  it("takes both sides in the investigation's order, without rejected ones", () => {
    const clues = [
      clue("A"),
      clue("B"),
      clue("C", { status: "rejected" }),
      clue("D"),
    ]
    const k = candidate({ supports: ["D", "C", "gone"], contradicts: ["A"] })
    expect(placeClues(k, clues).map((c) => c.id)).toEqual(["A", "D"])
  })

  it("goes on to the next one without a mark, round the end", () => {
    const clues = [clue("A"), clue("B"), clue("C")]
    expect(nextUnmarked(clues, { B: mark("same") }, "A")).toBe("C")
    expect(nextUnmarked(clues, { C: mark("same") }, "C")).toBe("A")
    const all = { A: mark("same"), B: mark("same"), C: mark("same") }
    expect(nextUnmarked(clues, all, "B")).toBeNull()
  })
})

describe("why a place was ruled out", () => {
  const nameOf = (sha256: string) =>
    ({ quay: "Quay", view: "Street view" })[sha256]

  it("names every clue under its mark, and the picture when it wasn't the last one", () => {
    const clues = [clue("A"), clue("B"), clue("C", { summary: "Ends here." })]
    const marks = {
      A: mark("same", "view"),
      B: mark("same", null),
      C: mark("different"),
    }
    expect(rejectReason("Looks wrong", clues, marks, "quay", nameOf)).toBe(
      "Looks wrong. Same: Clue A (compared with Street view); Clue B (without a picture). Different: Ends here."
    )
    // Compared with a picture that isn't on offer any more.
    expect(
      rejectReason("", clues.slice(2), { C: mark("same", "x") }, null, nameOf)
    ).toBe("Same: Ends here (compared with another picture).")
    expect(rejectReason("", [], {}, null, nameOf)).toBe("")
  })

  it("never exceeds what the API takes and never drops a mark", () => {
    const many = (n: number) =>
      Array.from({ length: n }, (_, i) =>
        clue(`X${i}`, { summary: `${i} ${"long ".repeat(90)}` })
      )
    const marksOf = (clues: ClueView[]) =>
      Object.fromEntries(clues.map((c) => [c.id, mark("cant_tell")]))
    const own = "x".repeat(800)
    const some = many(12)
    const short = rejectReason(own, some, marksOf(some), "quay", nameOf)
    expect(short.length).toBeLessThanOrEqual(2000)
    expect(short.match(/…/g)).toHaveLength(12)
    // 200 is the most a place can have: 100 for it, 100 against it.
    const most = many(200)
    const numbers = rejectReason(own, most, marksOf(most), "quay", nameOf)
    expect(numbers.length).toBeLessThanOrEqual(2000)
    expect(numbers).toContain("by their number")
    expect(numbers.endsWith("199; 200.")).toBe(true)
  })
})

describe("a check that is saved and gone on with", () => {
  const box: Bbox = [0, 0, 0.5, 0.5]
  const saved = (over: Partial<CheckMarkView>): CheckMarkView => ({
    candidate_id: "K1",
    clue_id: "A",
    verdict: null,
    reference_sha256: null,
    regions: {},
    marked_at: null,
    updated_at: "2026-12-22T08:00:00Z",
    ...over,
  })

  it("saves what a clue was judged against, or is being compared with", () => {
    const place = {
      ...NOTHING_CHECKED,
      reference: "view",
      marks: { A: mark("same") },
      regions: { A: { view: box }, B: { view: box, s: box }, C: { s: box } },
    }
    // Judged on the quay; looked at in the street view since.
    expect(toSave(place, "A")).toEqual({
      verdict: "same",
      reference_sha256: "quay",
      regions: { view: box },
    })
    expect(toSave(place, "B").reference_sha256).toBe("view")
    expect(toSave(place, "C")).toEqual({
      verdict: null,
      reference_sha256: null,
      regions: { s: box },
    })
    expect(toSave(place, "D")).toEqual({
      verdict: null,
      reference_sha256: null,
      regions: {},
    })
  })

  it("goes on with the marks, the regions and the picture compared last", () => {
    const items = [
      saved({
        clue_id: "B",
        verdict: "same",
        reference_sha256: "quay",
        // Later than the other, though its text sorts before it.
        updated_at: "2026-12-22T09:00:00.5Z",
      }),
      saved({ verdict: "cant_tell", updated_at: "2026-12-22T09:00:00Z" }),
      // Only a region of the subject: says nothing about what it is compared with.
      saved({
        clue_id: "C",
        regions: { s: box },
        updated_at: "2026-12-22T10:00:00Z",
      }),
    ]
    const place = savedCheck({ ...NOTHING_CHECKED, note: "typed" }, items)
    expect(place).toEqual({
      marks: { A: mark("cant_tell", null), B: mark("same") },
      regions: { A: {}, B: {}, C: { s: box } },
      reference: "quay",
      note: "typed",
    })
    // Judged without a picture last; and one picked in this tab stays.
    expect(savedCheck(NOTHING_CHECKED, [items[1]]).reference).toBeNull()
    expect(savedCheck(NOTHING_CHECKED, [items[2]]).reference).toBeUndefined()
    expect(
      savedCheck({ ...NOTHING_CHECKED, reference: "view" }, items).reference
    ).toBe("view")
  })
})

describe("what the bundle cuts", () => {
  const a: Bbox = [0.1, 0.1, 0.3, 0.3]
  const b: Bbox = [0.5, 0.2, 0.9, 0.6]
  const clues = [clue("A", { bbox: a }), clue("B", { bbox: b }), clue("C")]

  it("is around the clues marked on both pictures", () => {
    const place = {
      ...NOTHING_CHECKED,
      regions: { A: { r1: [0, 0, 0.5, 0.5] as Bbox } },
    }
    expect(comparedRegions(clues, place, "s", "r1")).toEqual({
      subject: a,
      reference: [0, 0, 0.5, 0.5],
    })
    // Drawn on another reference: it says nothing about this one.
    expect(comparedRegions(clues, place, "s", "r2")).toEqual({
      subject: [0.1, 0.1, 0.9, 0.6],
      reference: null,
    })
  })

  it("leaves out clues of a frame, and takes a region drawn for the check over the clue's own", () => {
    const place = {
      ...NOTHING_CHECKED,
      regions: { B: { s: [0.6, 0.6, 0.7, 0.7] as Bbox } },
    }
    const framed = [clue("A", { bbox: a, frame_sha256: "f" }), clues[1]]
    expect(comparedRegions(framed, place, "s", null)).toEqual({
      subject: [0.6, 0.6, 0.7, 0.7],
      reference: null,
    })
    expect(comparedRegions([clue("C")], place, "s", null).subject).toBeNull()
  })
})

describe("the frame a video is compared on (GEO-019)", () => {
  const on = (id: string, frame: string | null) =>
    clue(id, { frame_sha256: frame })
  const cut = (sha256: string, from = "video") =>
    makeEvidence({ sha256, mime: "image/jpeg", derived_from_sha256: from })
  const clues = [on("A", "f1"), on("B", "f1"), on("C", "f2"), on("D", null)]

  it("is the one with the most clues, and pairs drawn on the reference count first", () => {
    const evidence = [cut("f1"), cut("f2")]
    const frame = (of: ClueView[], place: PlaceCheck) =>
      comparedFrame(of, place, "r", "video", evidence)
    expect(frame(clues, NOTHING_CHECKED)).toBe("f1")
    const place = {
      ...NOTHING_CHECKED,
      regions: { C: { r: [0, 0, 1, 1] as Bbox } },
    }
    expect(frame(clues, place)).toBe("f2")
    expect(frame([clues[3]], place)).toBeNull()
  })

  it("is never one the bundle refuses: deleted, or recorded as cut from another video", () => {
    const frame = (evidence: EvidenceOut[]) =>
      comparedFrame(clues, NOTHING_CHECKED, "r", "video", evidence)
    expect(frame([cut("f2")])).toBe("f2")
    expect(frame([cut("f1", "copy"), cut("f2")])).toBe("f2")
    expect(frame([])).toBeNull()
  })
})

describe("close-ups", () => {
  /** The part of the picture that the frame shows, as shares of it. */
  const shows = (box: Bbox | null, w: number, h: number, aspect: number) => {
    const at = closeUp(box, { width: w, height: h }, aspect)
    const x0 = -at.left / at.width
    const y0 = -at.top / at.height
    return [x0, y0, x0 + 100 / at.width, y0 + 100 / at.height]
  }

  it("shows the whole region, undistorted, in any picture", () => {
    const boxes: Bbox[] = [
      [0.4, 0.4, 0.5, 0.6],
      [0, 0, 0.05, 0.9],
      [0.95, 0.9, 1, 1],
      [0, 0.45, 1, 0.55],
      [0, 0, 1, 1],
    ]
    for (const box of boxes)
      for (const [w, h] of [
        [1600, 900],
        [900, 1600],
        [4000, 500],
      ]) {
        const [x0, y0, x1, y1] = shows(box, w, h, 5 / 4)
        expect(x0).toBeLessThanOrEqual(box[0] + 1e-9)
        expect(y0).toBeLessThanOrEqual(box[1] + 1e-9)
        expect(x1).toBeGreaterThanOrEqual(box[2] - 1e-9)
        expect(y1).toBeGreaterThanOrEqual(box[3] - 1e-9)
        expect(((x1 - x0) * w) / ((y1 - y0) * h)).toBeCloseTo(5 / 4)
        // Bars at the sides only where one side is already the whole picture.
        const wide = x1 - x0 > 1 + 1e-9
        const high = y1 - y0 > 1 + 1e-9
        expect(wide && high).toBe(false)
      }
  })

  it("stays inside the picture at its edges", () => {
    const [, , x1, y1] = shows([0.95, 0.95, 1, 1], 1000, 1000, 1)
    expect(x1).toBeCloseTo(1)
    expect(y1).toBeCloseTo(1)
  })
})

describe("the pictures on offer for a place", () => {
  const pic = (sha256: string, from: string) => ({
    sha256,
    from,
    mime: "image/png",
  })

  it("puts views of the place first, views of other places last, and tells namesakes apart", () => {
    const taken = new Map<string, [number, number]>([
      ["far", [11, 50]],
      ["near", [10.001, 50]],
    ])
    const pictures = [
      pic("far", "Street view"),
      pic("up1", "Upload"),
      pic("near", "Street view"),
      pic("up2", "Upload"),
    ]
    expect(offersFor(candidate(), pictures, taken)).toEqual([
      { sha256: "near", name: "Street view, 71 m away", elsewhere: false },
      { sha256: "up1", name: "Upload (1)", elsewhere: false },
      { sha256: "up2", name: "Upload (2)", elsewhere: false },
      { sha256: "far", name: "Street view, 71 km away", elsewhere: true },
    ])
    // A place known only to 200 km can't call either of them elsewhere.
    expect(
      offersFor(candidate({ radius_m: 200_000 }), pictures, taken).some(
        (o) => o.elsewhere
      )
    ).toBe(false)
  })

  it("measures across the date line", () => {
    expect(distanceM([179.9, 0], [-179.9, 0])).toBeCloseTo(22_239, -1)
  })
})
