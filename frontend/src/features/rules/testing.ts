import type {
  AlertOut,
  MonitorKind,
  MonitorOut,
  RecipeOut,
  RuleKindsOut,
  RuleOut,
  RuleStartOut,
} from "@/api/gen/types.gen"

// Builders for the tests of rules (CORE-016), shaped like the server's answers.

export const SEARCH_KIND: MonitorKind = {
  adapter: "web_search",
  noun: "page",
  nouns: "pages",
  new: true,
  changed: false,
  gone: false,
  watched: [],
  media: false,
  unused: [],
}

export const RDAP_KIND: MonitorKind = {
  adapter: "ti_rdap",
  noun: "registration record",
  nouns: "registration records",
  new: false,
  changed: true,
  gone: false,
  watched: ["registrar"],
  media: false,
  unused: [],
}

export const CHANNEL_KIND: MonitorKind = {
  adapter: "capture_channel",
  noun: "post",
  nouns: "posts",
  new: true,
  changed: false,
  gone: false,
  watched: [],
  media: true,
  unused: [],
}

export const RULE_KINDS: RuleKindsOut = {
  alert_kinds: ["changes"],
  sources: ["evidence_sha256", "host", "photo_sha256", "title", "url"],
  values: [
    { adapter: "capture_channel", fields: ["key"] },
    { adapter: "ti_rdap", fields: ["ldh_name", "source_url", "registrar"] },
    { adapter: "web_search", fields: ["canonical_url"] },
  ],
  max_run_usd: 1000,
  max_day_starts: 100,
  max_day_usd: 10000,
}

export function makeMonitor(over: Partial<MonitorOut> = {}): MonitorOut {
  return {
    id: "mon1",
    case_id: "c1",
    case_title: "Harbour fire",
    name: "Harbour news",
    adapter: "web_search",
    input: { query: "harbour fire", max_results: 20 },
    every_s: 3600,
    severity: "info",
    media: "keep",
    media_waiting: 0,
    active: true,
    paused_by: null,
    created_at: "2026-12-20T08:00:00Z",
    last_run_at: "2026-12-22T08:00:00Z",
    last_ok_at: "2026-12-22T08:00:00Z",
    next_run_at: "2026-12-22T09:00:00Z",
    last_job_id: "job1",
    job_id: null,
    failures: 0,
    error_class: null,
    last_error: null,
    items: 12,
    unseen_alerts: 1,
    ...over,
  }
}

export function makeAlert(over: Partial<AlertOut> = {}): AlertOut {
  return {
    id: "al1",
    ts: "2026-12-22T08:00:00Z",
    kind: "changes",
    severity: "info",
    title: "Harbour news: 2 new pages",
    payload: {
      job_id: "job1",
      counts: { new: 2, changed: 0, gone: 0 },
      changes: [
        {
          change: "new",
          title: "No address",
          url: null,
          evidence_sha256: null,
          fields: [],
          values: {},
        },
        {
          change: "new",
          title: "Fire at the harbour",
          url: "https://News.example:8443/fire",
          evidence_sha256: null,
          fields: [],
          values: { canonical_url: "https://news.example:8443/fire" },
        },
      ],
    },
    monitor_id: "mon1",
    case_id: "c1",
    case_title: "Harbour fire",
    times: 1,
    seen_at: null,
    pushed_at: null,
    push_error: null,
    rule_start_id: null,
    ...over,
  }
}

const recipe = (
  name: string,
  title: string,
  input_schema: Record<string, unknown>,
  tools: RecipeOut["tools"] = []
): RecipeOut => ({
  name,
  title,
  summary: `${title}, step by step.`,
  steps: [],
  tools,
  input_schema: { title, type: "object", ...input_schema },
  enabled: true,
  off_reason: null,
})

export const RECIPES: RecipeOut[] = [
  recipe("domain_pivot", "Domain pivot", {
    required: ["domain"],
    properties: {
      domain: { type: "string", title: "Domain" },
      max_subdomains: {
        type: "integer",
        title: "Subdomains to look up",
        default: 25,
      },
    },
  }),
  recipe(
    "new_video",
    "New video",
    {
      properties: {
        url: {
          title: "Address of the post or video",
          default: null,
          anyOf: [{ type: "string", format: "uri" }, { type: "null" }],
        },
        evidence_sha256: {
          title: "Or a video of the case (SHA-256)",
          default: null,
          anyOf: [{ type: "string" }, { type: "null" }],
        },
        frames: {
          type: "string",
          title: "Frames to search",
          enum: ["pick", "auto"],
          default: "pick",
        },
        engines: {
          title: "Search engines",
          default: null,
          anyOf: [
            { type: "array", items: { type: "string" } },
            { type: "null" },
          ],
        },
      },
    },
    [
      { adapter: "media_ingest", title: "Media download", enabled: true },
      { adapter: "revimg_yandex", title: "Yandex Images", enabled: true },
      { adapter: "revimg_google_lens", title: "Google Lens", enabled: false },
    ]
  ),
]

export function makeRule(over: Partial<RuleOut> = {}): RuleOut {
  return {
    id: "rule1",
    case_id: "c1",
    case_title: "Harbour fire",
    name: "Look up new sites",
    active: true,
    active_since: "2026-12-21T08:00:00Z",
    alert_kind: "changes",
    monitor_id: "mon1",
    monitor_name: "Harbour news",
    changes: ["new"],
    action: "recipe",
    recipe: "domain_pivot",
    input: { max_subdomains: 25 },
    take: { domain: "host" },
    run_usd: 1,
    day_starts: 5,
    day_usd: 5,
    today_starts: 2,
    today_usd: 1.25,
    last_started_at: null,
    created_at: "2026-12-20T08:00:00Z",
    ...over,
  }
}

export function makeStart(over: Partial<RuleStartOut> = {}): RuleStartOut {
  return {
    id: "st1",
    rule_id: "rule1",
    rule_name: "Look up new sites",
    case_id: "c1",
    alert_id: "al1",
    alert_title: "Harbour news: 2 new pages",
    outcome: "started",
    reason: null,
    input: { domain: "news.example" },
    left_out: 1,
    job_id: "job9",
    job_status: "succeeded",
    investigation_id: null,
    investigation_status: null,
    max_usd: 1,
    spent_usd: 0,
    ts: "2026-12-22T08:01:00Z",
    ...over,
  }
}
