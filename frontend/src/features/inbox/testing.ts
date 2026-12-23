import type {
  InboxAlerts,
  InboxFinishedJob,
  InboxInvestigation,
  InboxMerge,
  InboxProposals,
  InboxRecipe,
  InboxRun,
  InboxRunningJob,
} from "@/api/gen/types.gen"
import { makeCase } from "@/test/msw"

// Builders for the inbox's tests. `computed_at` is 2026-10-03 09:00 (makeInbox).

const kase = { id: makeCase().id, title: makeCase().title }
const SUBJECT = "a".repeat(64)

export function waitingRun(over: Partial<InboxRun> = {}): InboxRun {
  return {
    kind: "run",
    id: "run:R1",
    case: kase,
    since: "2026-10-03T08:52:00Z",
    expires_at: "2026-10-03T09:02:00Z",
    run_id: "R1",
    job_id: "J1",
    investigation_id: null,
    adapter: "demo_echo",
    reason: "challenge on the results page",
    about: {
      evidence: { sha256: SUBJECT, name: "harbor.webp" },
      evidence_total: 1,
      text: null,
    },
    ...over,
  }
}

export function waitingAlerts(over: Partial<InboxAlerts> = {}): InboxAlerts {
  return {
    kind: "alerts",
    id: "alerts:MON1",
    case: kase,
    since: "2026-10-03T08:55:00Z",
    monitor_id: "MON1",
    alert_kind: "changes",
    title: "Harbour news: 1 new page",
    severity: "info",
    alert_ids: ["AL2", "AL1"],
    alerts: 2,
    ...over,
  }
}

export function waitingInvestigation(
  over: Partial<InboxInvestigation> = {}
): InboxInvestigation {
  return {
    kind: "investigation",
    id: "investigation:I1",
    case: kase,
    since: "2026-10-02T16:00:00Z",
    investigation_id: "I1",
    title: "harbor.webp",
    subject: { sha256: SUBJECT, name: "harbor.webp" },
    goal: null,
    reason: "done",
    detail: "The pier is the part to check.",
    tools: [],
    held_calls: 0,
    open_candidates: 2,
    leading: { candidate_id: "K1", label: "South Quay", score: 0.6 },
    ...over,
  }
}

export function waitingProposals(
  over: Partial<InboxProposals> = {}
): InboxProposals {
  return {
    kind: "proposals",
    id: "proposals:R2",
    case: { id: "01K6CASE000000000000000002", title: "Lanternfish" },
    since: "2026-10-01T09:00:00Z",
    run_id: "R2",
    job_id: "J2",
    investigation_id: null,
    adapter: "ai_extract",
    about: {
      evidence: { sha256: "b".repeat(64), name: "capture.txt" },
      evidence_total: 1,
      text: null,
    },
    proposal_ids: ["P1", "P2", "P3"],
    schemas: { Address: 2, UserAccount: 1 },
    statements: 5,
    ...over,
  }
}

export function waitingRecipe(over: Partial<InboxRecipe> = {}): InboxRecipe {
  return {
    kind: "recipe",
    id: "recipe:J5",
    case: kase,
    since: "2026-10-03T08:30:00Z",
    job_id: "J5",
    recipe: "new_video",
    prompt: "Pick the frames to search.",
    options: 12,
    about: {
      evidence: null,
      evidence_total: 0,
      text: "https://video.example/1",
    },
    ...over,
  }
}

export function waitingMerge(over: Partial<InboxMerge> = {}): InboxMerge {
  return {
    kind: "merge",
    id: "merge:M1",
    case: kase,
    since: "2026-10-03T08:00:00Z",
    suggestion_id: "M1",
    reason: "same name",
    score: 0.82,
    a: { id: "E1", schema: "Person", caption: "M. Sorel" },
    b: { id: "E2", schema: "Person", caption: "Marc Sorel" },
    ...over,
  }
}

export function runningJob(
  over: Partial<InboxRunningJob> = {}
): InboxRunningJob {
  return {
    kind: "job",
    id: "job:J3",
    case: kase,
    since: "2026-10-03T08:59:00Z",
    job_id: "J3",
    recipe: "reverse_image_search",
    adapters: ["revimg_yandex"],
    status: "running",
    about: { evidence: null, evidence_total: 0, text: "port.example" },
    runs: 5,
    runs_ended: 2,
    ...over,
  }
}

export function finishedJob(
  over: Partial<InboxFinishedJob> = {}
): InboxFinishedJob {
  return {
    id: "job:J4",
    case: kase,
    finished_at: "2026-10-03T08:30:00Z",
    job_id: "J4",
    recipe: null,
    adapters: ["demo_echo"],
    status: "succeeded",
    about: { evidence: null, evidence_total: 0, text: "port.example" },
    results: 4,
    failures: [],
    ...over,
  }
}
