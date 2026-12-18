import { describe, expect, it } from "vitest"

import type { CandidateView, ClueView, StepView } from "@/api/gen/types.gen"
import {
  areaConstraints,
  boundsOf,
  boxBetween,
  boxFromPercent,
  boxToPercent,
  budgetLine,
  buildOverlay,
  candidateName,
  centreOf,
  circlePolygon,
  CLUE_TYPES,
  describeStep,
  formatDistance,
  label,
  parseArea,
  parsePoint,
  sortCandidates,
  trailJobIds,
  type OverlayColors,
} from "./model"

const colors: OverlayColors = {
  proposed: "blue",
  ai: "violet",
  confirmed: "green",
  rejected: "red",
  eliminated: "grey",
  within: "blue",
  notWithin: "red",
  draft: "black",
  ring: "white",
}

function clue(over: Partial<ClueView> = {}): ClueView {
  return {
    id: "C1",
    investigation_id: "I1",
    frame_sha256: null,
    type: "street_sign",
    value: {},
    summary: "Blue sign",
    bbox: [0.1, 0.1, 0.4, 0.3],
    origin: "operator",
    status: "accepted",
    confidence: 1,
    constraints: [],
    skill: null,
    run_id: null,
    evidence_sha256: null,
    ai_meta: null,
    created_at: "2026-12-18T10:00:00Z",
    decided_at: null,
    ...over,
  }
}

function candidate(over: Partial<CandidateView> = {}): CandidateView {
  return {
    id: "K1",
    investigation_id: "I1",
    geom: { type: "Point", coordinates: [2.2945, 48.8584] },
    radius_m: null,
    label: "",
    reasoning: "",
    rank: null,
    score: null,
    score_parts: {},
    confidence: 1,
    status: "proposed",
    eliminated_by: null,
    supports: [],
    contradicts: [],
    origin: "operator",
    run_id: null,
    ai_meta: null,
    entity_id: null,
    created_at: "2026-12-18T10:00:00Z",
    decided_at: null,
    ...over,
  }
}

function step(over: Partial<StepView>): StepView {
  return {
    id: 1,
    investigation_id: "I1",
    seq: 1,
    kind: "operator",
    payload: {},
    run_id: null,
    job_id: null,
    ts: "2026-12-18T10:00:00Z",
    ...over,
  }
}

const square = {
  type: "Polygon" as const,
  coordinates: [
    [
      [0, 0],
      [4, 0],
      [4, 2],
      [0, 2],
      [0, 0],
    ],
  ],
}

describe("clue boxes (UI-006)", () => {
  it("normalises a drag in any direction and clamps it to the picture", () => {
    expect(boxBetween({ x: 0.6, y: 0.7 }, { x: 0.2, y: 0.25 })).toEqual([
      0.2, 0.25, 0.6, 0.7,
    ])
    expect(boxBetween({ x: -0.3, y: 0.5 }, { x: 0.5, y: 1.4 })).toEqual([
      0, 0.5, 0.5, 1,
    ])
  })

  it("drops a box too small to mean anything", () => {
    expect(boxBetween({ x: 0.5, y: 0.5 }, { x: 0.505, y: 0.9 })).toBeNull()
  })

  it("reads a typed box in percent, and refuses anything that isn't one", () => {
    expect(boxFromPercent(["10", "20", "40", "50.5"])).toEqual([
      0.1, 0.2, 0.4, 0.505,
    ])
    expect(boxFromPercent(["10", "20", "", "50"])).toBeNull()
    expect(boxFromPercent(["10", "20", "140", "50"])).toBeNull()
    expect(boxFromPercent(["40", "20", "40", "50"])).toBeNull()
    expect(boxFromPercent(["60", "20", "40", "50"])).toBeNull()
    expect(boxToPercent([0.1, 0.2, 0.4, 0.505])).toEqual([
      "10",
      "20",
      "40",
      "50.5",
    ])
  })

  it("has the 32 clue types of doc 13 §5.3, each with a readable label", () => {
    expect(CLUE_TYPES).toHaveLength(32)
    expect(label("road_marking")).toBe("Road marking")
    expect(label("text")).toBe("Readable text")
  })
})

describe("coordinates", () => {
  it("parses latitude then longitude, with comma or space", () => {
    expect(parsePoint("48.85837, 2.29448")).toEqual({
      ok: true,
      value: [2.29448, 48.85837],
    })
    expect(parsePoint(" -33.9 151.2 ")).toEqual({
      ok: true,
      value: [151.2, -33.9],
    })
  })

  it("refuses out-of-range and malformed points with what to write", () => {
    for (const bad of ["91, 0", "0, 181", "abc", "1,2,3", ""]) {
      const p = parsePoint(bad)
      expect(p.ok).toBe(false)
      if (!p.ok) expect(p.error).toMatch(/latitude, then longitude/)
    }
  })

  it("closes typed corners into a polygon, and names the bad line", () => {
    const area = parseArea("10, 10\n10, 20\n\n20, 15\n")
    expect(area).toEqual({
      ok: true,
      value: {
        type: "Polygon",
        coordinates: [
          [
            [10, 10],
            [20, 10],
            [15, 20],
            [10, 10],
          ],
        ],
      },
    })
    expect(parseArea("10, 10\n10, 20")).toEqual({
      ok: false,
      error: "An area needs at least three corners.",
    })
    expect(parseArea("10, 10\nnope\n20, 15")).toEqual({
      ok: false,
      error: "Line 2 isn't a latitude, longitude pair.",
    })
  })

  it("draws an uncertainty circle of the right size, closed", () => {
    const ring = circlePolygon([0, 0], 111_195).coordinates[0]
    expect(ring).toHaveLength(49)
    expect(ring[0]).toEqual(ring.at(-1))
    expect(ring[0][1]).toBeCloseTo(1, 2) // 111 km north is one degree
    expect(Math.max(...ring.map((p) => p[0]))).toBeCloseTo(1, 2)
  })

  it("finds the bounds and centre of points and areas", () => {
    expect(boundsOf(square)).toEqual([0, 0, 4, 2])
    expect(centreOf(square)).toEqual([2, 1])
    expect(centreOf({ type: "Point", coordinates: [5, 6] })).toEqual([5, 6])
    expect(boundsOf({})).toBeNull()
  })

  it("formats distances and budget lines", () => {
    expect(formatDistance(250)).toBe("250 m")
    expect(formatDistance(1500)).toBe("1.5 km")
    expect(formatDistance(60_000)).toBe("60 km")
    expect(budgetLine(3, 8)).toBe("3 of 8")
    expect(budgetLine(undefined, 400_000)).toBe("0 of 400,000")
  })
})

describe("map overlay", () => {
  it("colours candidates by status, with AI proposals in the AI colour", () => {
    const overlay = buildOverlay(
      [
        candidate({ id: "a" }),
        candidate({ id: "b", origin: "ai" }),
        candidate({ id: "c", status: "confirmed" }),
        candidate({ id: "d", status: "rejected" }),
        candidate({ id: "e", status: "eliminated" }),
      ],
      [],
      null,
      colors
    )
    const colorOf = (id: string) =>
      overlay.features.find((f) => f.properties?.candidateId === id)?.properties
        ?.color
    expect(colorOf("a")).toBe("blue")
    expect(colorOf("b")).toBe("violet")
    expect(colorOf("c")).toBe("green")
    expect(colorOf("d")).toBe("red")
    expect(colorOf("e")).toBe("grey")
    // Decided-against candidates are drawn first, so live ones sit on top.
    expect(overlay.features.at(-1)?.properties?.candidateId).toBe("c")
  })

  it("gives a point its uncertainty circle and rings the selected one", () => {
    const overlay = buildOverlay(
      [candidate({ radius_m: 500 })],
      [],
      "K1",
      colors
    )
    expect(overlay.features.map((f) => f.geometry.type)).toEqual([
      "Polygon",
      "Point",
    ])
    expect(overlay.features[1].properties).toMatchObject({
      strokeColor: "white",
      strokeWidth: 3,
    })
  })

  it("draws area candidates and the areas clues rule in or out, skipping rejected clues", () => {
    const within = clue({
      id: "in",
      constraints: [{ kind: "within", value: square }],
    })
    const out = clue({
      id: "out",
      constraints: [
        { kind: "not_within", value: square },
        { kind: "country_in", value: ["GB"] },
      ],
    })
    const dropped = clue({
      id: "no",
      status: "rejected",
      constraints: [{ kind: "within", value: square }],
    })
    expect(
      areaConstraints([within, out, dropped]).map((a) => a.clueId)
    ).toEqual(["in", "out"])
    const overlay = buildOverlay(
      [candidate({ geom: square })],
      [within, out, dropped],
      null,
      colors
    )
    expect(overlay.features.map((f) => f.properties?.kind)).toEqual([
      "constraint",
      "constraint",
      "candidate",
    ])
    expect(overlay.features[1].properties?.color).toBe("red")
  })

  it("shows what is being placed: a point with its radius, or the corners so far", () => {
    const point = buildOverlay([], [], null, colors, {
      tool: "candidate",
      point: [1, 2],
      radiusM: 100,
    })
    expect(point.features.map((f) => f.geometry.type)).toEqual([
      "Polygon",
      "Point",
    ])
    const two = buildOverlay([], [], null, colors, {
      tool: "area",
      points: [
        [0, 0],
        [1, 1],
      ],
    })
    expect(two.features.map((f) => f.geometry.type)).toEqual([
      "LineString",
      "Point",
      "Point",
    ])
    const three = buildOverlay([], [], null, colors, {
      tool: "area",
      points: [
        [0, 0],
        [1, 1],
        [2, 0],
      ],
    })
    expect(three.features[0].geometry.type).toBe("Polygon")
  })

  it("lists confirmed first, then proposals by rank, then the rest", () => {
    const sorted = sortCandidates([
      candidate({ id: "rejected", status: "rejected" }),
      candidate({ id: "second", rank: 2 }),
      candidate({ id: "confirmed", status: "confirmed" }),
      candidate({ id: "first", rank: 1 }),
    ])
    expect(sorted.map((c) => c.id)).toEqual([
      "confirmed",
      "first",
      "second",
      "rejected",
    ])
    expect(candidateName(candidate())).toBe("48.85840, 2.29450")
    expect(candidateName(candidate({ label: "Tower" }))).toBe("Tower")
  })
})

describe("trail", () => {
  const names = {
    clue: (id: string) => `clue ${id}`,
    candidate: (id: string) => `candidate ${id}`,
  }

  it("says what the operator did, naming the clue or candidate", () => {
    const cases: [Record<string, unknown>, string, string | undefined][] = [
      [{ action: "open" }, "Opened the investigation", undefined],
      [{ action: "clue.add", clue_ids: ["C1"] }, "Added a clue", "clue C1"],
      [{ action: "clue.reject", clue_id: "C1" }, "Rejected a clue", "clue C1"],
      [
        { action: "candidate.add", candidate_ids: ["K1"] },
        "Added a candidate",
        "candidate K1",
      ],
      [
        { action: "candidate.confirm", latitude: 48.8584, longitude: 2.2945 },
        "Confirmed the location",
        "48.85840, 2.29450",
      ],
      [
        {
          action: "candidate.reject",
          candidate_id: "K1",
          reason: "wrong side",
        },
        "Rejected a candidate",
        "candidate K1: wrong side",
      ],
      [
        { action: "feedback", text: "ignore Europe" },
        "Note for the next round",
        "ignore Europe",
      ],
      [
        { action: "update", status: "closed" },
        "Closed the investigation",
        undefined,
      ],
    ]
    for (const [payload, title, detail] of cases) {
      const entry = describeStep(step({ payload }), names)
      expect(entry).toMatchObject({ actor: "You", title })
      expect(entry.detail).toBe(detail)
    }
  })

  it("reads the agent's steps too, whatever their payload holds", () => {
    expect(
      describeStep(
        step({ kind: "round", payload: { round: 2, reasoning: "Cyrillic" } }),
        names
      )
    ).toEqual({ actor: "Agent", title: "Round 2", detail: "Cyrillic" })
    expect(
      describeStep(
        step({ kind: "tool_call", payload: { tool: "media_ocr" } }),
        names
      )
    ).toMatchObject({ actor: "Tool", title: "Asked for media_ocr" })
    expect(describeStep(step({ kind: "solver", payload: {} }), names)).toEqual({
      actor: "Solver",
      title: "Candidates re-ranked",
      detail: undefined,
    })
  })

  it("picks the newest jobs the trail names, each once", () => {
    const steps = [
      step({ seq: 1, job_id: "J1" }),
      step({ seq: 2 }),
      step({ seq: 3, job_id: "J2" }),
      step({ seq: 4, job_id: "J2" }),
      step({ seq: 5, job_id: "J3" }),
    ]
    expect(trailJobIds(steps, 2)).toEqual(["J3", "J2"])
    expect(trailJobIds([step({})])).toEqual([])
  })
})
