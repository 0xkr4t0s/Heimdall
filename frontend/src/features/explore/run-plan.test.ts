import { describe, expect, it } from "vitest"

import { planTools, type RunCase } from "./run-plan"
import { makePivot } from "./testing"

const kase = (id: string, more: Partial<RunCase> = {}): RunCase => ({
  id,
  title: id,
  noisyActions: false,
  archived: false,
  ...more,
})

describe("one tool on a whole set (GRAPH-011, GRAPH-007)", () => {
  it("puts at most 50 runs in a job, and one case", () => {
    const found = [
      ...Array.from({ length: 250 }, (_, n) => ({
        caseId: "a",
        pivots: [makePivot(`${n}.example`)],
      })),
      { caseId: "b", pivots: [makePivot("0.example")] },
    ]
    const [plan] = planTools(found, [kase("a"), kase("b")])
    expect(plan.runs).toBe(251)
    expect(plan.entities).toBe(251)
    expect(plan.jobs.map((j) => [j.caseId, j.runs])).toEqual([
      ["a", 50],
      ["a", 50],
      ["a", 50],
      ["a", 50],
      ["a", 50],
      ["b", 1],
    ])
    expect(plan.jobs[0].body).toMatchObject({
      adapters: ["ti_rdap"],
      input: {},
    })
    expect(plan.jobs[0].body.each).toHaveLength(50)
    // One run needs no list.
    expect(plan.jobs[5].body).toEqual({
      adapters: ["ti_rdap"],
      input: { domain: "0.example" },
    })
    const all = plan.jobs.flatMap((j) => j.body.each ?? [j.body.input])
    expect(all).toHaveLength(251)
  })

  it("runs a value two entities share once in a case", () => {
    const found = ["x", "x"].map((v) => ({
      caseId: "a",
      pivots: [makePivot(v)],
    }))
    const [plan] = planTools(found, [kase("a")])
    expect([plan.runs, plan.entities]).toEqual([1, 2])
  })

  it("says what it leaves out and why", () => {
    const noisy = makePivot("x", { noisy: true })
    const found = ["a", "b", "c", "d"].map((caseId) => ({
      caseId,
      pivots: [noisy],
    }))
    const [plan] = planTools(found, [
      kase("a", { noisyActions: true }),
      kase("b"),
      kase("c", { archived: true, noisyActions: true }),
    ])
    expect(plan.jobs.map((j) => j.caseId)).toEqual(["a"])
    expect(plan.noisy).toBe(true)
    expect(plan.leftOut.map((l) => [l.caseId, l.why])).toEqual([
      ["b", "needs noisy actions on for this case"],
      ["c", "the case is archived"],
      ["d", "the case could not be read"],
    ])
  })

  it("starts nothing for a tool that is off, and lists it last", () => {
    const off = makePivot("x", {
      adapter: "off",
      enabled: false,
      off_reason: "no key",
    })
    const plans = planTools(
      [{ caseId: "a", pivots: [off, makePivot("x")] }],
      [kase("a")]
    )
    expect(plans.map((p) => p.runs)).toEqual([1, 0])
    expect(plans[1].leftOut[0].why).toBe("no key")
    expect(plans[1].jobs).toEqual([])
  })
})
