// Folding SSE run events (docs/07-api-spec.md §4) into live job state. Pure, so it is unit-tested.

export type RunEvent = {
  id: number
  job_id: string
  run_id: string | null
  adapter: string | null
  type: string
  ts: string
  payload: Record<string, unknown>
}

export type LiveRun = {
  runId: string
  adapter: string
  status: string | null // null until a run_status event arrives; callers fall back to the API's value
  pct: number
  message: string | null
  results: number
  evidence: number
  errorClass: string | null
  errorMessage: string | null
  needsHuman: string | null
}

export type LiveJob = {
  status: string | null
  runs: Record<string, LiveRun>
  lastEventId: number
}

export const TERMINAL_JOB = new Set([
  "succeeded",
  "partial",
  "failed",
  "cancelled",
])

export const emptyLiveJob: LiveJob = { status: null, runs: {}, lastEventId: 0 }

function run(state: LiveJob, ev: RunEvent): LiveRun {
  const id = ev.run_id as string
  return (
    state.runs[id] ?? {
      runId: id,
      adapter: ev.adapter ?? "",
      status: null,
      pct: 0,
      message: null,
      results: 0,
      evidence: 0,
      errorClass: null,
      errorMessage: null,
      needsHuman: null,
    }
  )
}

export function applyEvent(state: LiveJob, ev: RunEvent): LiveJob {
  if (ev.id <= state.lastEventId) return state
  const next: LiveJob = { ...state, lastEventId: ev.id }
  if (ev.type === "job_status")
    return { ...next, status: String(ev.payload.status) }
  if (!ev.run_id) return next

  const current = run(state, ev)
  let updated: LiveRun
  switch (ev.type) {
    case "run_status": {
      const status = String(ev.payload.status)
      updated = {
        ...current,
        status,
        errorClass:
          (ev.payload.error_class as string | undefined) ??
          (status === "running" ? null : current.errorClass),
        errorMessage:
          (ev.payload.error_message as string | undefined) ??
          (status === "running" ? null : current.errorMessage),
        needsHuman:
          status === "needs_human" ? String(ev.payload.reason ?? "") : null,
        pct: status === "succeeded" ? 100 : current.pct,
      }
      break
    }
    case "progress":
      updated = {
        ...current,
        pct: Number(ev.payload.pct ?? current.pct),
        message: String(ev.payload.msg ?? ""),
      }
      break
    case "result":
      updated = { ...current, results: current.results + 1 }
      break
    case "evidence":
      updated = { ...current, evidence: current.evidence + 1 }
      break
    case "needs_human":
      updated = {
        ...current,
        status: "needs_human",
        needsHuman: String(ev.payload.reason ?? ""),
      }
      break
    default:
      return next
  }
  return { ...next, runs: { ...state.runs, [current.runId]: updated } }
}
