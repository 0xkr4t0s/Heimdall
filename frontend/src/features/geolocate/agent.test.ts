import { describe, expect, it } from "vitest"

import type {
  AgentState,
  InvestigationView,
  ToolCall,
} from "@/api/gen/types.gen"
import {
  agentControls,
  agentLine,
  describeInput,
  inputEvidence,
  liveJobIds,
  parseCount,
} from "./agent"

const SHA = "9f2c41d0b8a7e3c155d09fa2c4e18b670a3d9e2f71c6b458e2d1a90c77b3e41a"

function call(over: Partial<ToolCall> = {}): ToolCall {
  return { id: "T1", input: {}, round: 1, tool: "web_search", ...over }
}

function inv(
  agent: AgentState | undefined,
  over: Partial<InvestigationView> = {}
): InvestigationView {
  return {
    id: "I1",
    case_id: "CASE",
    subject_sha256: SHA,
    subject_kind: "image",
    title: "",
    status: "open",
    mode: "autopilot",
    budget: {},
    used: {},
    skills: [],
    created_at: "",
    updated_at: "",
    agent,
    ...over,
  }
}

const wait = (reason: string, detail = ""): AgentState["wait"] =>
  ({ reason, detail, tools: [], since: "2026-12-22T10:00:00Z" }) as NonNullable<
    AgentState["wait"]
  >

describe("what the operator may do next", () => {
  const actions = (...args: Parameters<typeof inv>) =>
    agentControls(inv(...args)).actions

  it("offers only what the runtime accepts", () => {
    expect(actions(undefined)).toEqual(["run", "next"])
    expect(actions({ phase: "idle" }, { mode: "step" })).toEqual(["next"])
    expect(actions({ phase: "round" }, { status: "running" })).toEqual([
      "pause",
      "cancel",
    ])
    expect(
      actions(
        { phase: "tools", calls: [call({ state: "running" })] },
        { status: "running" }
      )
    ).toEqual(["pause", "cancel"])
    // Paused while a round still runs: it can be taken back, not started again.
    expect(
      actions({ phase: "round", paused: true }, { status: "running" })
    ).toEqual(["resume", "cancel"])
    expect(
      actions(
        { phase: "tools", paused: true, wait: wait("paused") },
        { status: "waiting" }
      )
    ).toEqual(["resume", "next", "cancel"])
    expect(
      actions({ phase: "idle", wait: wait("done") }, { status: "waiting" })
    ).toEqual(["resume", "next"])
    expect(actions({ phase: "idle" }, { status: "confirmed" })).toEqual([])
    expect(actions({ phase: "idle" }, { status: "closed" })).toEqual([])
  })

  it("leaves going on without held calls to the prompt that names them", () => {
    const held = agentControls(
      inv(
        {
          phase: "tools",
          outside_tools: "ask",
          calls: [call({ state: "held" })],
          wait: wait("outside_tools"),
        },
        { status: "waiting" }
      )
    )
    expect(held.actions).toEqual(["cancel"])
    expect(held.held).toHaveLength(1)
  })

  it("keeps calls held for private details apart from the approval (AI-013)", () => {
    const calls = [
      call({ id: "1.1", state: "held", outside: true }),
      {
        ...call({ id: "1.2", state: "held", outside: false }),
        private: [{ kind: "name", value: "Jane Doering", field: "query" }],
      },
    ]
    const controls = (outside_tools: "ask" | "allowed", paused = false) =>
      agentControls(
        inv(
          { phase: "tools", outside_tools, paused, calls },
          { status: "waiting" }
        )
      )
    const asked = controls("ask")
    expect(asked.held.map((c) => c.id)).toEqual(["1.1"])
    expect(asked.privateCalls.map((c) => c.id)).toEqual(["1.2"])
    const allowed = controls("allowed")
    expect(allowed.held).toEqual([])
    expect(allowed.actions).toEqual(["cancel"])
    // After a pause the runtime asks again, so going on is the header's to offer.
    expect(controls("allowed", true)).toMatchObject({
      privateCalls: [],
      actions: ["resume", "next", "cancel"],
    })
    expect(
      agentLine(inv({ wait: wait("private_values") }, { status: "waiting" }))
    ).toMatchObject({ tone: "warning" })
  })
})

describe("what the agent is doing", () => {
  it("says it in a sentence, and which waits a bigger budget ends", () => {
    expect(agentLine(inv(undefined))).toBeNull()
    expect(agentLine(inv({ phase: "round", round: 2 }))?.text).toBe(
      "Round 2 is running."
    )
    expect(
      agentLine(
        inv({
          phase: "tools",
          round: 2,
          paused: true,
          calls: [call({ state: "running" })],
        }),
        { web_search: "Web search" }
      )?.text
    ).toBe("Round 2 is waiting for Web search. It pauses after this.")
    expect(
      agentLine(inv({ round: 8, wait: wait("budget.rounds", "8 of 8 rounds") }))
    ).toMatchObject({
      budget: true,
      text: "Out of budget: 8 of 8 rounds. Raise it to go on.",
    })
    // AI-012: a conversation's budget, and a model without a price, which no budget helps.
    const spent = wait("budget.usd", "$5.00 of $5.00 used")
    expect(agentLine(inv({ round: 8, wait: spent }))).toMatchObject({
      budget: true,
      text: "Out of budget: $5.00 of $5.00 used. Raise it to go on.",
    })
    const unpriced = wait("budget.usd", "no price is set for claude-x")
    expect(agentLine(inv({ round: 8, wait: unpriced }))).toEqual({
      tone: "warning",
      text: "Stopped: no price is set for claude-x.",
    })
    expect(
      agentLine(inv({ round: 3, wait: wait("round_failed", "timed out") }))
        ?.text
    ).toBe("Round 3 didn't finish: timed out")
    expect(
      agentLine(inv({ wait: wait("done") }, { status: "confirmed" }))
    ).toBeNull()
  })

  it("listens to the jobs in flight before the trail's", () => {
    expect(
      liveJobIds({ phase: "round", round_job_id: "R" }, ["J2", "R", "J1"])
    ).toEqual(["R", "J2", "J1"])
    expect(
      liveJobIds(
        {
          phase: "tools",
          round_job_id: "R",
          calls: [
            call({ state: "running", job_id: "T" }),
            call({ state: "held", job_id: null }),
          ],
        },
        ["R"]
      )
    ).toEqual(["T", "R"])
  })
})

describe("what a call sends", () => {
  it("names pictures and places instead of spelling them out", () => {
    const input = {
      evidence_sha256: SHA,
      lat: 48.8584,
      lon: 2.2945,
      query: "Harbour Café",
      page: null,
    }
    expect(describeInput(input)).toEqual([
      "at 48.85840, 2.29450",
      "evidence 9f2c41d0…",
      "query: Harbour Café",
    ])
    expect(describeInput({ latitude: 1, longitude: 2 })).toEqual([
      "at 1.00000, 2.00000",
    ])
    expect(inputEvidence({ images: [{ sha256: SHA }, SHA] })).toEqual([SHA])
    expect(describeInput({ text: "x".repeat(300) })[0]).toHaveLength(167)
  })
})

it("reads a budget as typed", () => {
  expect(parseCount("400,000")).toBe(400000)
  expect(parseCount(" 12 ")).toBe(12)
  for (const bad of ["", "-1", "1.5", "many"])
    expect(parseCount(bad)).toBeNull()
})
