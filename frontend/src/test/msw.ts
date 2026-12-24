import { http, HttpResponse } from "msw"
import { setupServer } from "msw/node"

import type {
  AdapterOut,
  AiPlans,
  AiStatus,
  AiUsageOut,
  HelperOut,
  CaseOut,
  CodeOut,
  EvidenceEntryOut,
  EvidenceGroupOut,
  EvidenceOut,
  InboxOut,
  JobOut,
  NoteOut,
  PlateServices,
  PlanSignInOut,
} from "@/api/gen/types.gen"

export const ORIGIN = "http://localhost:3000"
export const api = (path: string) => `${ORIGIN}/api${path}`

export const me = { id: "op1", username: "operator", csrf_token: "csrf-token" }

export function makeCase(overrides: Partial<CaseOut> = {}): CaseOut {
  return {
    id: "01K6CASE000000000000000001",
    title: "Grain terminal fire",
    description: "Find the first upload.",
    tags: ["media"],
    status: "open",
    noisy_actions: false,
    llm_policy: "hosted",
    created_at: "2026-10-03T08:00:00Z",
    updated_at: "2026-10-03T08:30:00Z",
    ...overrides,
  }
}

export function makeEvidence(
  overrides: Partial<EvidenceOut> = {}
): EvidenceOut {
  return {
    sha256: "9f2c41d0b8a7e3c155d09fa2c4e18b670a3d9e2f71c6b458e2d1a90c77b3e41a",
    case_id: makeCase().id,
    size: 2048,
    mime: "image/png",
    original_name: "frame.png",
    captured_at: "2026-10-03T08:31:00Z",
    source_url: null,
    origin: "upload",
    adapter: null,
    adapter_version: null,
    run_id: null,
    derived_from_sha256: null,
    transform: null,
    phash: null,
    archive_urls: {},
    ...overrides,
  }
}

/** An item as it stands in a group, with what a tile shows of it. */
export function makeEntry(
  overrides: Partial<EvidenceEntryOut> = {}
): EvidenceEntryOut {
  const item = makeEvidence(overrides)
  const image = item.mime.startsWith("image/")
  return {
    ...item,
    kind: image ? "image" : item.mime.startsWith("text/") ? "text" : "other",
    thumbnail: image,
    matches: true,
    text_length: 0,
    excerpt: null,
    ...overrides,
  }
}

/** What came in as `items[0]`, with everything else in `items`. */
export function makeGroup(
  items: EvidenceEntryOut[],
  overrides: Partial<EvidenceGroupOut> = {}
): EvidenceGroupOut {
  const [first] = items
  return {
    id: first.sha256,
    captured_at: first.captured_at,
    origin: first.origin,
    original_name: first.original_name,
    source_url: first.source_url,
    adapter: first.adapter,
    run_id: first.run_id,
    source_deleted: false,
    items,
    ...overrides,
  }
}

export function makeJob(overrides: Partial<JobOut> = {}): JobOut {
  return {
    id: "01K6JOB0000000000000000001",
    case_id: makeCase().id,
    recipe: null,
    investigation_id: null,
    input: { message: "hello" },
    status: "running",
    created_at: "2026-10-03T08:39:00Z",
    started_at: "2026-10-03T08:39:01Z",
    finished_at: null,
    runs: [
      {
        id: "01K6RUN0000000000000000001",
        adapter: "demo_echo",
        adapter_version: "1.0.0",
        tool_version: null,
        input: { message: "hello" },
        status: "running",
        error_class: null,
        error_message: null,
        egress_route: "direct",
        queue: "default",
        attempts: 1,
        started_at: "2026-10-03T08:39:01Z",
        finished_at: null,
      },
    ],
    ...overrides,
  }
}

export const demoAdapter: AdapterOut = {
  name: "demo_echo",
  title: "Demo echo",
  version: "1.0.0",
  kind: "api",
  inputs: ["Text"],
  outputs: [],
  source_key: "demo",
  enabled: true,
  off_reason: null,
  egress_route: "direct",
  default_route: "direct",
  last_success_at: null,
  last_failure_at: null,
  last_failure_class: null,
  metrics: {
    window_days: 7,
    runs: 0,
    succeeded: 0,
    failed: 0,
    success_rate: null,
    latency_p50_ms: null,
    latency_p95_ms: null,
  },
  canary: null,
  input_schema: {
    type: "object",
    required: ["message"],
    properties: {
      message: { type: "string", title: "Message", maxLength: 2000 },
      steps: {
        type: "integer",
        title: "Steps",
        default: 3,
        minimum: 1,
        maximum: 50,
      },
      ask_human: { type: "boolean", title: "Ask Human", default: false },
    },
  },
}

export const notes: NoteOut[] = []

export const aiStatus: AiStatus = {
  hosted: {
    configured: true,
    api_key_set: true,
    api_key_source: "environment",
    api_key_hint: null,
    api_key_updated_at: null,
    api_key_problem: null,
    key_storage_ready: true,
    model: "claude-opus-5-6",
    effort: "high",
    route: "direct",
    route_known: true,
  },
  local: {
    configured: false,
    url_set: false,
    model: "llama3.1:8b",
    embed_model: "nomic-embed-text",
  },
  policies: ["hosted", "local_only", "disabled"],
  default_policy: "hosted",
}

const plateService = {
  official: false,
  returns: "Make, model and year",
  terms: "Paid by lookup",
  url: "https://plates.example/",
  needs_key: true,
  ready: false,
  key_source: null,
  key_hint: null,
  key_updated_at: null,
  key_problem: null,
  key_env: "HEIMDALL_ADAPTER__INV_PLATE__REGCHECK_API_KEY",
}

/** One register without a key and two services that lack theirs. */
export const plateServices: PlateServices = {
  key_storage_ready: true,
  countries_with_states: ["AU", "CA", "PK", "US"],
  services: [
    {
      ...plateService,
      id: "rdw",
      title: "RDW open data",
      official: true,
      countries: ["NL"],
      terms: "Free, no key",
      needs_key: false,
      ready: true,
      key_env: null,
    },
    {
      ...plateService,
      id: "dvla",
      title: "DVLA Vehicle Enquiry Service",
      official: true,
      countries: ["GB"],
      terms: "Free key, on application",
      key_env: "HEIMDALL_ADAPTER__INV_PLATE__DVLA_API_KEY",
    },
    {
      ...plateService,
      id: "regcheck",
      title: "RegCheck",
      countries: ["FR", "GB", "NL", "US"],
    },
  ],
}

const aiPlan = {
  connects_with: "key" as const,
  billing: "subscription" as const,
  says_url: "https://provider.example/terms",
  manage_url: "https://provider.example/usage",
  connected: false,
  account: null,
  key_hint: null,
  problem: null,
}

export const aiPlans: AiPlans = {
  choice: null,
  choice_problem: null,
  plans: [
    {
      ...aiPlan,
      id: "chatgpt",
      name: "ChatGPT",
      company: "OpenAI",
      connects_with: "sign_in",
      standing: "allowed",
      takes_sound: false,
      says: "OpenAI offers this sign-in for locally hosted apps.",
    },
    {
      ...aiPlan,
      id: "glm",
      name: "GLM Coding Plan",
      company: "Z.ai",
      standing: "ruled_out",
      takes_sound: false,
      says: "Z.ai says the plan may only be used within its supported tools.",
    },
    {
      ...aiPlan,
      id: "claudecode",
      name: "Claude Code",
      company: "Anthropic",
      connects_with: "helper",
      standing: "unclear",
      takes_sound: false,
      says: "Anthropic says the sign-in is for ordinary use of its own apps.",
    },
    {
      ...aiPlan,
      id: "openrouter",
      name: "OpenRouter",
      company: "OpenRouter and the company that runs the model",
      billing: "per_token",
      standing: "allowed",
      takes_sound: true,
      says: "One key for the models of many companies.",
    },
  ],
  sign_in_waiting: false,
  key_storage_ready: true,
}

const noUse = {
  calls: 0,
  input_tokens: 0,
  output_tokens: 0,
  images: 0,
  image_tokens: 0,
  hosted_tokens: 0,
  local_tokens: 0,
  cost_usd: 0,
  unpriced_calls: 0,
  pending_calls: 0,
}

export const aiUsage: AiUsageOut = {
  limits: {
    case_tokens: null,
    day_tokens: null,
    case_usd: null,
    day_usd: null,
    prices: {},
  },
  limits_source: "environment",
  hosted_model: "claude-opus-5-6",
  hosted_model_priced: false,
  day: noUse,
  day_started_at: "2026-12-18T00:00:00Z",
  blocked: null,
}

export const noHelper: HelperOut = {
  paired: null,
  connected: false,
  actions: [],
  pairing_expires_at: null,
  problem: null,
}

export const noPlanSignIn: PlanSignInOut = {
  helper: "not_paired",
  running: null,
  last_end: null,
}

export const noCode: CodeOut = {
  helper: "not_paired",
  session: null,
  last_end: null,
}

export function makeInbox(overrides: Partial<InboxOut> = {}): InboxOut {
  const waiting = overrides.waiting ?? []
  const running = overrides.running ?? []
  const finished = overrides.finished ?? []
  return {
    waiting,
    waiting_total: waiting.length,
    running,
    running_total: running.length,
    finished,
    finished_total: finished.length,
    since: "2026-10-02T09:00:00Z",
    computed_at: "2026-10-03T09:00:00Z",
    ...overrides,
  }
}

/** Default handlers: a signed-in operator with one open case and nothing else. Tests override per case. */
export const handlers = [
  http.get(api("/auth/me"), () => HttpResponse.json(me)),
  http.get(api("/inbox"), () => HttpResponse.json(makeInbox())),
  http.get(api("/cases"), () =>
    HttpResponse.json({ items: [makeCase()], next_cursor: null })
  ),
  http.get(api("/cases/:id"), () => HttpResponse.json(makeCase())),
  http.get(api("/cases/:id/jobs"), () =>
    HttpResponse.json({ items: [], next_cursor: null })
  ),
  http.get(api("/cases/:id/evidence"), () =>
    HttpResponse.json({ items: [], next_cursor: null })
  ),
  http.get(api("/cases/:id/evidence/groups"), () =>
    HttpResponse.json({ items: [], total: 0, next_cursor: null })
  ),
  http.get(api("/evidence/:sha/tools"), ({ params, request }) =>
    HttpResponse.json({
      sha256: params.sha,
      case_id: new URL(request.url).searchParams.get("case_id"),
      tools: [],
      investigation: null,
    })
  ),
  http.get(api("/cases/:id/near-duplicates"), () => HttpResponse.json([])),
  http.get(api("/cases/:id/merge-suggestions"), () =>
    HttpResponse.json({ items: [] })
  ),
  http.get(api("/cases/:id/cross-case-matches"), () =>
    HttpResponse.json({ items: [], truncated: false })
  ),
  http.get(api("/entities/:id/cross-case-matches"), () =>
    HttpResponse.json({ items: [], truncated: false })
  ),
  http.get(api("/cases/:id/sanctions"), ({ params }) =>
    HttpResponse.json({
      case_id: params.id,
      datasets: [],
      items: [],
      screened: 0,
      total: 0,
    })
  ),
  http.get(api("/cases/:id/geoint/investigations"), () =>
    HttpResponse.json({ items: [] })
  ),
  http.get(api("/cases/:id/investigations"), () =>
    HttpResponse.json({ items: [] })
  ),
  http.post(api("/explore"), () =>
    HttpResponse.json({ items: [], next_cursor: null, total: 0 })
  ),
  http.get(api("/explore/vocabulary"), () =>
    HttpResponse.json({ types: [], properties: [] })
  ),
  http.get(api("/sets"), () => HttpResponse.json({ items: [] })),
  http.get(api("/entities/:id/sanctions"), ({ params }) =>
    HttpResponse.json({
      entity_id: params.id,
      screened: false,
      datasets: [],
      matches: [],
      total: 0,
      cut_short: false,
    })
  ),
  http.get(api("/cases/:id/reference"), ({ params }) =>
    HttpResponse.json({
      case_id: params.id,
      datasets: [],
      items: [],
      searched: 0,
      total: 0,
    })
  ),
  http.get(api("/entities/:id/reference"), ({ params }) =>
    HttpResponse.json({
      entity_id: params.id,
      searched: false,
      datasets: [],
      matches: [],
      total: 0,
      cut_short: false,
    })
  ),
  http.get(api("/cases/:id/notes"), () =>
    HttpResponse.json({ items: notes, next_cursor: null })
  ),
  http.get(api("/cases/:id/ai/proposals"), () =>
    HttpResponse.json({ items: [] })
  ),
  http.get(api("/cases/:id/ai/decisions"), () =>
    HttpResponse.json({ items: [] })
  ),
  http.get(api("/cases/:id/ai/summary"), () =>
    HttpResponse.json({ latest: null, pending_job_id: null })
  ),
  http.get(api("/cases/:id/export/narrative"), () =>
    HttpResponse.json({ latest: null, pending_job_id: null, error: null })
  ),
  http.get(api("/cases/:id/ai/suggestions"), () =>
    HttpResponse.json({ latest: null, pending_job_id: null })
  ),
  http.get(api("/monitors"), () => HttpResponse.json({ items: [] })),
  http.get(api("/adapters"), () => HttpResponse.json([demoAdapter])),
  http.get(api("/recipes"), () => HttpResponse.json([])),
  http.get(api("/rules"), () => HttpResponse.json({ items: [] })),
  http.get(api("/rule-starts"), () =>
    HttpResponse.json({ items: [], next_cursor: null })
  ),
  http.get(api("/entities/:id/recipes"), () => HttpResponse.json([])),
  http.get(api("/ai/status"), () => HttpResponse.json(aiStatus)),
  http.get(api("/plate-services"), () => HttpResponse.json(plateServices)),
  http.get(api("/ai/plans"), () => HttpResponse.json(aiPlans)),
  http.get(api("/mcp/access"), () =>
    HttpResponse.json({ enabled: false, tokens: [] })
  ),
  http.get(api("/helper"), () => HttpResponse.json(noHelper)),
  http.get(api("/helper/sign-in"), () => HttpResponse.json(noPlanSignIn)),
  http.get(api("/code"), () => HttpResponse.json(noCode)),
  http.get(api("/ai/usage"), () => HttpResponse.json(aiUsage)),
  http.get(api("/cases/:id/ai/usage"), () =>
    HttpResponse.json({ ...aiUsage, case: aiUsage.day })
  ),
]

export const server = setupServer(...handlers)
