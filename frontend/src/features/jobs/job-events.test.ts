import { describe, expect, it } from "vitest"

import { applyEvent, emptyLiveJob, type RunEvent } from "./job-events"

let id = 0
const ev = (
  type: string,
  payload: Record<string, unknown>,
  run_id: string | null = "r1"
): RunEvent => ({
  id: ++id,
  job_id: "j1",
  run_id,
  adapter: "demo_echo",
  type,
  ts: "2026-10-03T08:00:00Z",
  payload,
})

describe("applyEvent (CORE-003)", () => {
  it("tracks job status, progress, results, evidence and errors per run", () => {
    const events = [
      ev("job_status", { status: "queued" }, null),
      ev("run_status", { status: "running" }),
      ev("evidence", { sha256: "a" }),
      ev("result", { step: 1 }),
      ev("progress", { pct: 50, msg: "step 1" }),
      ev("run_status", {
        status: "failed",
        error_class: "ParseError",
        error_message: "layout changed",
      }),
      ev("job_status", { status: "failed" }, null),
    ]
    const state = events.reduce(applyEvent, emptyLiveJob)
    expect(state.status).toBe("failed")
    expect(state.runs.r1).toMatchObject({
      status: "failed",
      pct: 50,
      message: "step 1",
      results: 1,
      evidence: 1,
      errorClass: "ParseError",
      errorMessage: "layout changed",
    })
  })

  it("ignores replayed events it has already seen (Last-Event-ID)", () => {
    const result = ev("result", {})
    const once = applyEvent(emptyLiveJob, result)
    expect(applyEvent(once, result)).toBe(once)
  })

  it("records and clears the hand-off reason (UI-003)", () => {
    let state = applyEvent(
      emptyLiveJob,
      ev("needs_human", { reason: "solve the CAPTCHA" })
    )
    expect(state.runs.r1.needsHuman).toBe("solve the CAPTCHA")
    state = applyEvent(state, ev("run_status", { status: "running" }))
    expect(state.runs.r1.needsHuman).toBeNull()
  })
})
