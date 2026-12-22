import { describe, expect, it } from "vitest"

import type {
  CandidateView,
  ClueView,
  StepView,
  Wait,
} from "@/api/gen/types.gen"
import { makeEvidence } from "@/test/msw"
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
  constraintName,
  describeStep,
  eliminatedBy,
  formatDistance,
  label,
  leadOf,
  type OverlayColors,
  parseArea,
  parsePoint,
  sameSource,
  scoreParts,
  sortCandidates,
  statusText,
  stepEvidence,
  topScore,
  toolPictures,
  trailJobIds,
} from "./model"

const colors: OverlayColors = {
  notChecked: "violet",
  checked: "green",
  ruledOut: "grey",
  draft: "black",
  ring: "white",
  space: "teal",
  hits: "purple",
  sun: "orange",
  street: "slate",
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
  it("gives a candidate the mark of its state, whoever proposed it", () => {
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
    const look = (id: string) => {
      const p = overlay.features.find(
        (f) => f.properties?.candidateId === id
      )?.properties
      return [p?.mark, p?.color]
    }
    expect(look("a")).toEqual(["not_checked", "violet"])
    expect(look("b")).toEqual(["not_checked", "violet"])
    expect(look("c")).toEqual(["checked", "green"])
    expect(look("d")).toEqual(["ruled_out", "grey"])
    expect(look("e")).toEqual(["ruled_out", "grey"])
    // Decided-against candidates are drawn first, so live ones sit on top.
    expect(overlay.features.at(-1)?.properties?.candidateId).toBe("c")
  })

  it("gives a point its uncertainty circle, dashed until checked, and enlarges the selected one", () => {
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
    expect(overlay.features[0].properties?.dashed).toBe(true)
    expect(overlay.features[1].properties?.selected).toBe(true)
    const checked = buildOverlay(
      [candidate({ radius_m: 500, status: "confirmed" })],
      [],
      null,
      colors
    )
    expect(checked.features[0].properties?.dashed).toBe(false)
    expect(checked.features[1].properties?.selected).toBe(false)
  })

  it("draws area candidates and the areas clues rule in or out, skipping rejected clues", () => {
    const within = clue({
      id: "in",
      status: "proposed",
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
    expect(overlay.features[0].properties).toMatchObject({
      color: "violet",
      dashed: true,
    })
    expect(overlay.features[0].properties?.hatch).toBeUndefined()
    expect(overlay.features[1].properties).toMatchObject({
      color: "green",
      dashed: false,
      hatch: true,
    })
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

describe("shortlist", () => {
  it("reads which clue ruled a candidate out, and how", () => {
    expect(eliminatedBy("01JF#0:country_in")).toEqual({
      clueId: "01JF",
      kind: "country_in",
    })
    expect(eliminatedBy("01JF")).toEqual({ clueId: "01JF", kind: "" })
    expect(constraintName("country_in")).toBe("not in the countries it allows")
    expect(constraintName("")).toBe("")
  })

  it("scales a score by the clues that stand, not by the other candidates", () => {
    expect(topScore([])).toBe(1)
    expect(
      topScore([
        clue(),
        clue({ status: "proposed", confidence: 0.6 }),
        clue({ status: "rejected" }),
      ])
    ).toBeCloseTo(2.3)
  })

  it("says what a waiting investigation waits for (UI-009)", () => {
    const waits = (reason: Wait["reason"]) =>
      statusText({
        status: "waiting",
        agent: { wait: { reason, since: "2026-12-18T10:00:00Z" } },
      })
    expect(waits("done")).toBe("Ready to check")
    expect(waits("outside_tools")).toBe("Needs an answer")
    expect(waits("private_values" as never)).toBe("Needs an answer")
    expect(waits("budget.rounds")).toBe("Out of budget")
    expect(waits("budget.input_tokens")).toBe("Out of budget")
    expect(waits("budget.usd" as Wait["reason"])).toBe("Out of budget")
    expect(waits("round_failed")).toBe("Round failed")
    expect(statusText({ status: "waiting" })).toBe("Waiting for you")
    // A wait left over from before the operator confirmed says nothing now.
    expect(
      statusText({
        status: "confirmed",
        agent: { wait: { reason: "done", since: "2026-12-18T10:00:00Z" } },
      })
    ).toBe("Checked by you")
  })

  it("finds every file made from the subject's picture", () => {
    const made = (sha256: string, from: string | null, mime = "image/png") =>
      makeEvidence({ sha256, derived_from_sha256: from, mime })
    const evidence = [
      made("video", null, "video/mp4"),
      made("frame", "video"),
      made("other frame", "video"),
      made("crop", "frame"),
      made("crop of crop", "crop"),
      made("sibling crop", "frame"),
      made("street view", null),
    ]
    expect([...sameSource(evidence, "frame")].sort()).toEqual([
      "crop",
      "crop of crop",
      "frame",
      "sibling crop",
    ])
    // A crop as the subject: the picture it was cut from shows the same thing.
    expect([...sameSource(evidence, "crop")].sort()).toEqual([
      "crop",
      "crop of crop",
      "frame",
      "sibling crop",
    ])
    expect([...sameSource([], "frame")]).toEqual(["frame"])
  })

  it("keeps the parts of a score that count, and marks web leads", () => {
    expect(
      scoreParts(
        candidate({ score_parts: { support: 1.5, prior: 0, challenge: -0.5 } })
      )
    ).toEqual([
      { name: "Clues for it", value: 1.5 },
      { name: "Challenge pass", value: -0.5 },
    ])
    expect(leadOf(candidate())).toBeNull()
    expect(
      leadOf(candidate({ ai_meta: { lead: "https://example.org/a" } }))
    ).toEqual({
      url: "https://example.org/a",
      title: "https://example.org/a",
      sha256: null,
    })
  })
})

describe("trail", () => {
  const names = {
    clue: (id: string) => `clue ${id}`,
    candidate: (id: string) => `candidate ${id}`,
    tool: (id: string) => `tool ${id}`,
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
    ).toMatchObject({ actor: "Agent", title: "Round 2", detail: "Cyrillic" })
    expect(
      describeStep(
        step({ kind: "tool_call", payload: { tool: "media_ocr" } }),
        names
      )
    ).toMatchObject({ actor: "Tool", title: "Started tool media_ocr" })
    expect(
      describeStep(step({ kind: "solver", payload: {} }), names)
    ).toMatchObject({ actor: "Solver", title: "Candidates re-ranked" })
    expect(
      describeStep(step({ kind: "runtime", payload: {} }), names).title
    ).toBe("Runtime")
  })

  it("says what a round added, which skills it used and what it left out", () => {
    const entry = describeStep(
      step({
        kind: "round",
        payload: {
          round: 3,
          reasoning: "Two signs agree",
          clue_ids: ["C1", "C2"],
          candidate_ids: ["K1"],
          tool_calls: [],
          skills_loaded: ["road_marking"],
          dropped: [{ what: "clue", why: "no region" }],
        },
      }),
      names
    )
    expect(entry.notes).toEqual([
      "Added 2 clues, 1 candidate",
      "Skills used: Road marking",
      "Left out 1 item: no region",
    ])
  })

  it("tells a tool's result from a failure, a refusal and what went to the solver", () => {
    const result = (payload: Record<string, unknown>) =>
      describeStep(
        step({ kind: "tool_result", payload: { tool: "x", ...payload } }),
        names
      )
    expect(
      result({ status: "succeeded", summary: "4 lines", results_total: 4 })
    ).toMatchObject({ title: "Result from tool x", detail: "4 lines" })
    expect(result({ status: "succeeded", results_total: 1 }).notes).toEqual([
      "1 result",
    ])
    expect(result({ status: "failed", detail: "timed out" })).toMatchObject({
      title: "tool x failed",
      detail: "timed out",
      failed: true,
    })
    expect(result({ status: "refused", detail: "is off" }).title).toBe(
      "tool x wasn't run"
    )
    expect(result({ solver: {}, summary: "3 places" }).title).toBe(
      "Used what tool x found"
    )
  })

  it("names what a solver pass ruled out, brought back and couldn't combine", () => {
    const entry = describeStep(
      step({
        kind: "solver",
        payload: {
          text: "1 ruled out",
          newly_eliminated: ["K2"],
          eliminated: [
            { id: "K1", clue_id: "C9", kind: "within", by: "C9#0:within" },
            { id: "K2", clue_id: "C1", kind: "country_in", by: "C1#0" },
          ],
          restored: ["K3"],
          conflicts: [
            { a: "C1#0:country_in", b: "C2#1:within", what: "space" },
          ],
        },
      }),
      names
    )
    expect(entry.detail).toBe("1 ruled out")
    expect(entry.notes).toEqual([
      "Ruled out candidate K2: not in the countries it allows (clue C1)",
      "Back in play: candidate K3",
      "These can't both hold: clue C1; clue C2",
    ])
  })

  it("reads the runtime's waits, the leads and the challenge", () => {
    const runtime = (payload: Record<string, unknown>) =>
      describeStep(step({ kind: "runtime", payload }), names)
    expect(
      runtime({
        event: "waiting",
        reason: "outside_tools",
        calls: [{ tool: "web_search", reason: "a shop name" }],
      })
    ).toMatchObject({
      title: "Asks to use outside tools",
      notes: ["tool web_search: a shop name"],
    })
    // AI-013
    expect(
      runtime({
        event: "waiting",
        reason: "private_values",
        calls: [
          {
            tool: "web_search",
            reason: "to find them",
            private: [
              { kind: "name", value: "Jane Doering", field: "query" },
              { kind: "evidence", value: "ab".repeat(32), field: "image" },
            ],
          },
        ],
      })
    ).toMatchObject({
      title: "Asks before it sends private details of the case",
      notes: [
        "tool web_search: Jane Doering, a file of the case that isn't part of this investigation",
      ],
    })
    const read = { event: "outside_read", tool: "web_search", texts: 4 }
    expect(runtime({ ...read, quoted: 2, withheld: 1 })).toMatchObject({
      title: "Read what tool web_search found",
      detail: "Quoted from 2 of 4 texts",
      notes: ["Held back 1 text that gives the agent instructions"],
    })
    expect(
      runtime({ ...read, quoted: 0, withheld: 4, failed: true })
    ).toMatchObject({
      title: "Couldn't read what tool web_search found",
      failed: true,
    })
    const operator = (payload: Record<string, unknown>) =>
      describeStep(step({ kind: "operator", payload }), names)
    expect(
      operator({ action: "private.release", calls: [{ tool: "web_search" }] })
    ).toMatchObject({
      title: "Let private details of the case go out",
      detail: "tool web_search",
    })
    expect(operator({ action: "agent.resume", not_sent: ["1.2"] }).detail).toBe(
      "Without sending the private details"
    )
    expect(
      runtime({ event: "round_failed", round: 2, error: "no answer" })
    ).toMatchObject({
      title: "Round 2 failed",
      detail: "no answer",
      failed: true,
    })
    expect(
      runtime({
        event: "leads",
        leads: [{ place: "Pier 3", outcome: "added", title: "Harbour news" }],
      }).notes
    ).toEqual(["Pier 3: added: Harbour news"])
    expect(
      runtime({
        event: "challenge",
        candidate_id: "K1",
        assessment: "The poles differ",
        contradictions: [{ text: "Wooden poles", severity: "strong" }],
      })
    ).toMatchObject({
      title: "Challenged candidate K1",
      detail: "The poles differ",
      notes: ["Strong: Wooden poles"],
    })
    expect(
      runtime({ event: "challenge", candidate_id: "K1", error: "cap" }).failed
    ).toBe(true)
  })

  it("says what was marked when the location was confirmed", () => {
    const entry = describeStep(
      step({
        payload: {
          action: "candidate.confirm",
          candidate_id: "K1",
          note: "Same gate",
          marks: [
            { clue_id: "C1", verdict: "cant_tell" },
            { clue_id: "C2", verdict: "same" },
            { clue_id: "C3", verdict: "same" },
          ],
        },
      }),
      names
    )
    expect(entry.notes).toEqual([
      "Note: Same gate",
      "Same: clue C2; clue C3",
      "Can't tell: clue C1",
    ])
  })

  it("finds the evidence of a step, and the tools' pictures newest first", () => {
    const confirmed = step({
      payload: {
        action: "candidate.confirm",
        evidence_sha256: "m",
        bundle: [{ role: "trail", sha256: "t", mime: "application/json" }],
      },
    })
    expect(stepEvidence(confirmed).map((e) => [e.sha256, e.name])).toEqual([
      ["m", "Manifest"],
      ["t", "Trail"],
    ])
    const shot = (sha256: string, mime = "image/png") =>
      step({
        kind: "tool_result",
        payload: { tool: "geo_streetview", evidence: [{ sha256, mime }] },
      })
    expect(
      toolPictures(
        [shot("a"), shot("subject"), shot("p", "text/html"), shot("b")],
        "subject",
        names.tool
      )
    ).toEqual([
      { sha256: "b", mime: "image/png", from: "tool geo_streetview" },
      { sha256: "a", mime: "image/png", from: "tool geo_streetview" },
    ])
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
