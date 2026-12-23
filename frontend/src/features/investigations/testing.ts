import type {
  AgentState,
  CandidateView,
  CaseInvestigationView,
  ClueView,
  GeointState,
  InvestigationPlan,
  InvestigationView,
  ProposalOut,
  SessionView,
  ProposedStatement,
  StepView,
} from "@/api/gen/types.gen"

// A case investigation for the tests of the run view, in the shapes the server gives (docs/13 §4.8).
// Everything in it is made up. It has run for a while: a plan was approved, some lookups are back,
// one runs, and what it found waits.

export const CASE_ID = "01K6CASE000000000000000001"
export const INVESTIGATION_ID = "01K6CASEINV00000000000001"
export const POST = "c4".repeat(32)
const GOAL =
  "Who runs lanternfish.example and the two shops it sends people to? Were they set up together?"
const at = (time: string) => `2026-10-03T${time}Z`

export const plan: InvestigationPlan = {
  id: "toolu_3_0",
  since: at("09:02:00"),
  summary:
    "The post names three domains and a person. I would read who registered the domains and which certificates they share, then look the seller's name up.",
  steps: [
    {
      tool: "ti_rdap",
      title: "RDAP registration",
      purpose: "Read who registered the three domains, and when",
      targets: [
        "lanternfish.example",
        "tide-shop.example",
        "deep-shop.example",
      ],
      leaves: true,
      outside: false,
    },
    {
      tool: "ti_crtsh",
      title: "crt.sh (certificate transparency)",
      purpose: "See whether they share a certificate",
      targets: ["lanternfish.example"],
      leaves: true,
      outside: false,
    },
    {
      tool: "media_c2pa",
      title: "Content credentials",
      purpose: "Check where the shop's banner was made",
      targets: ["the banner in the post"],
      leaves: false,
      outside: false,
    },
    {
      tool: "fact_google",
      title: "Published fact checks",
      purpose: "See whether the shops were reported before",
      targets: ["Marek Sorel tide shop"],
      leaves: true,
      outside: true,
      private: [{ kind: "name", value: "Marek Sorel", field: "query" }],
    },
  ],
}

export const approved: InvestigationPlan = {
  ...plan,
  steps: plan.steps.slice(0, 3),
}

function step(
  seq: number,
  time: string,
  kind: StepView["kind"],
  payload: Record<string, unknown>,
  run_id: string | null = null
): StepView {
  return {
    id: seq,
    investigation_id: INVESTIGATION_ID,
    seq,
    ts: at(time),
    kind,
    payload,
    run_id,
    job_id: null,
  }
}

const call = (
  seq: number,
  time: string,
  id: string,
  tool: string,
  input: Record<string, unknown>
) =>
  step(seq, time, "tool_call", { call_id: id, input, tool, round: 2 }, `T${id}`)

const result = (
  seq: number,
  time: string,
  id: string,
  tool: string,
  input: Record<string, unknown>,
  over: Record<string, unknown>
) =>
  step(
    seq,
    time,
    "tool_result",
    {
      call_id: id,
      tool,
      input,
      round: 2,
      job_id: `JOB${id}`,
      status: "succeeded",
      detail: "",
      evidence: [],
      evidence_total: 0,
      results: [],
      results_total: 0,
      summary: "",
      ...over,
    },
    `T${id}`
  )

export const steps: StepView[] = [
  step(1, "09:00:00", "operator", {
    action: "open",
    goal: GOAL,
    mode: "autopilot",
  }),
  step(2, "09:00:01", "operator", { action: "agent.start", mode: "autopilot" }),
  step(3, "09:00:05", "runtime", { event: "session_opened", round: 1 }, "R1"),
  step(
    4,
    "09:00:40",
    "round",
    {
      round: 1,
      note: "",
      tool_calls: [
        { tool: "evidence_list", input: {}, reason: "" },
        {
          tool: "evidence_read",
          input: { evidence: "P-c4c4c4c4", question: "Which names?" },
          reason: "",
        },
      ],
    },
    "R1"
  ),
  step(5, "09:02:00", "runtime", {
    event: "waiting",
    reason: "plan",
    round: 1,
    plan,
  }),
  step(6, "09:05:00", "operator", {
    action: "plan.approve",
    plan: plan.id,
    left_out: [4],
    text: "No searches by name yet.",
    tools: ["ti_rdap", "ti_crtsh", "media_c2pa"],
  }),
  step(
    7,
    "09:05:30",
    "round",
    {
      round: 2,
      reasoning:
        "The three domains come first. If one person registered them, the registry may say so.",
      tool_calls: [
        {
          tool: "ti_rdap",
          input: { query: "lanternfish.example" },
          reason: "",
        },
        { tool: "ti_rdap", input: { query: "tide-shop.example" }, reason: "" },
        { tool: "ti_rdap", input: { query: "deep-shop.example" }, reason: "" },
      ],
    },
    "R2"
  ),
  call(8, "09:05:31", "2.1", "ti_rdap", { query: "lanternfish.example" }),
  call(9, "09:05:31", "2.2", "ti_rdap", { query: "tide-shop.example" }),
  call(10, "09:05:31", "2.3", "ti_rdap", { query: "deep-shop.example" }),
  result(
    11,
    "09:05:40",
    "2.1",
    "ti_rdap",
    { query: "lanternfish.example" },
    { summary: "Registered 2026-02-11", results_total: 1 }
  ),
  result(
    12,
    "09:05:42",
    "2.2",
    "ti_rdap",
    { query: "tide-shop.example" },
    { summary: "Registered 2026-02-11", results_total: 1 }
  ),
  result(
    13,
    "09:05:44",
    "2.3",
    "ti_rdap",
    { query: "deep-shop.example" },
    { status: "failed", detail: "The registry answered 429." }
  ),
  step(
    14,
    "09:06:10",
    "runtime",
    { event: "outside_read", call_id: "2.2", texts: 1, withheld: 1 },
    "R3"
  ),
  step(
    15,
    "09:07:00",
    "round",
    {
      round: 3,
      reasoning:
        "Two of the domains were registered on the same day. The post says who sells there, so I note that and look at the certificates next.",
      tool_calls: [
        { tool: "propose_findings", input: { entities: [] }, reason: "" },
        {
          tool: "ti_crtsh",
          input: { domain: "lanternfish.example" },
          reason: "",
        },
      ],
    },
    "R3"
  ),
  call(16, "09:07:20", "3.1", "ti_crtsh", { domain: "lanternfish.example" }),
]

const SELLS = "Marek Sorel sells through the Tide Shop"

const statement = (
  id: number,
  prop: string,
  prop_type: string,
  value: string
): ProposedStatement => ({
  id,
  prop,
  prop_type,
  value,
  ai_meta: { model: "claude-opus-5-6", quote: SELLS },
  confidence: 0.8,
  evidence_sha256: POST,
})

function proposal(
  entity_id: string,
  entity_schema: string,
  caption: string,
  statements: ProposedStatement[],
  targets: Record<string, string> = {}
): ProposalOut {
  return {
    id: `R3.${entity_id}`,
    run_id: "R3",
    entity_id,
    entity_schema,
    entity_live: false,
    caption,
    created_at: at("09:07:05"),
    adapter: "ai_investigate",
    model: "claude-opus-5-6",
    prompt: "case.v1",
    statements,
    targets,
  }
}

export const person = proposal("E-marek", "Person", "Marek Sorel", [
  statement(1, "name", "name", "Marek Sorel"),
])
export const shop = proposal("E-shop", "Company", "Tide Shop", [
  statement(2, "name", "name", "Tide Shop"),
])
export const seat = proposal(
  "E-seat",
  "Directorship",
  "Marek Sorel, Tide Shop",
  [
    statement(3, "director", "entity", "E-marek"),
    statement(4, "organization", "entity", "E-shop"),
  ],
  { "E-marek": "Marek Sorel", "E-shop": "Tide Shop" }
)
export const proposals: ProposalOut[] = [person, shop, seat]

export const names: ClueView = {
  id: "H-names",
  investigation_id: INVESTIGATION_ID,
  type: "other",
  value: { place: "Port Verra", quote: "pick up at the market in Port Verra" },
  summary: "The post names Port Verra",
  frame_sha256: null,
  bbox: null,
  origin: "ai",
  status: "proposed",
  confidence: 0.6,
  constraints: [],
  skill: null,
  run_id: "R3",
  evidence_sha256: POST,
  ai_meta: { model: "claude-opus-5-6" },
  created_at: at("09:07:06"),
  decided_at: null,
}

export const place: CandidateView = {
  id: "K-verra",
  investigation_id: INVESTIGATION_ID,
  geom: { type: "Point", coordinates: [16.825, 42.3142] },
  radius_m: 900,
  label: "Port Verra market",
  reasoning: "The post offers pick-up at the market there.",
  rank: 1,
  score: 0.9,
  score_parts: {},
  confidence: 0.6,
  status: "proposed",
  eliminated_by: null,
  supports: ["H-names"],
  contradicts: [],
  origin: "ai",
  run_id: "R3",
  ai_meta: { model: "claude-opus-5-6" },
  entity_id: null,
  created_at: at("09:07:07"),
  decided_at: null,
}

export function agentState(
  over: Partial<CaseInvestigationView["agent"]> = {}
): CaseInvestigationView["agent"] {
  return {
    phase: "tools",
    round: 3,
    paused: false,
    once: false,
    outside_tools: "ask",
    outside_tools_allowed_at: null,
    budget_stop: false,
    round_job_id: null,
    ledger_input_tokens: 90000,
    ledger_output_tokens: 4000,
    done: null,
    calls: [
      {
        id: "3.1",
        round: 3,
        tool: "ti_crtsh",
        input: { domain: "lanternfish.example" },
        reason: "",
        state: "running",
        outside: false,
        job_id: "JOB3.1",
        run_id: "T3.1",
      },
    ],
    plan: approved,
    ...over,
  } as AgentState & CaseInvestigationView["agent"]
}

export function caseInvestigation(
  over: Partial<CaseInvestigationView> = {}
): CaseInvestigationView {
  return {
    id: INVESTIGATION_ID,
    case_id: CASE_ID,
    subject_sha256: "",
    subject_kind: "goal",
    title: "Who runs lanternfish.example?",
    goal: GOAL,
    status: "running",
    mode: "autopilot",
    budget: { max_rounds: 8, max_tool_calls: 30, max_input_tokens: 400000 },
    used: {
      rounds: 3,
      tool_calls: 4,
      input_tokens: 90000,
      output_tokens: 4000,
    },
    skills: [],
    created_at: at("09:00:00"),
    updated_at: at("09:07:20"),
    agent: agentState(),
    ...over,
  }
}

/** One that locates a picture: the recorded API leaves the goal out. */
export function pictureInvestigation(): InvestigationView {
  const inv: Partial<CaseInvestigationView> = caseInvestigation()
  delete inv.goal
  return inv as InvestigationView
}

/** One that has proposed its first plan and waits for the answer. */
export function planned(): CaseInvestigationView {
  return caseInvestigation({
    status: "waiting",
    agent: agentState({
      phase: "tools",
      round: 1,
      calls: [],
      plan: undefined,
      proposed_plan: plan,
      wait: {
        reason: "plan",
        detail: plan.summary,
        since: plan.since,
        tools: plan.steps.map((s) => s.tool),
      },
    } as unknown as Partial<CaseInvestigationView["agent"]>),
  })
}

export function runState(over: Partial<GeointState> = {}): GeointState {
  const trail = over.steps ?? steps
  return {
    investigation: caseInvestigation(),
    clues: [names],
    candidates: [place],
    steps: trail,
    steps_total: trail.length,
    solver: null,
    ...over,
  }
}

export const session: SessionView = {
  budget: {
    max_minutes: 60,
    max_usd: 5,
    used_minutes: 7.2,
    used_usd: 1.84,
    exhausted: null,
  },
  session: {
    id: "S1",
    created_at: at("09:00:05"),
    ended_at: null,
    ended_why: null,
    messages: 12,
    model: "claude-opus-5-6",
  },
}
