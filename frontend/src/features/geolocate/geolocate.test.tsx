import { fireEvent, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type {
  CandidateView,
  CheckMarkIn,
  CheckMarkView,
  ClueView,
  EvidenceOut,
  GeointState,
  InvestigationView,
  MapConfig,
  SessionBudgetIn,
  SessionView,
  SolverSummary,
  StepView,
  ToolBox,
  ToolCall,
  ToolOffer,
  Wait,
} from "@/api/gen/types.gen"
import type { MapViewProps } from "@/features/map/map-view"
import { BENGALI, transcript } from "@/features/jobs/results/samples"
import { FakeEventSource } from "@/test/event-source"
import { api, makeCase, makeEvidence, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

// MapLibre needs WebGL, which jsdom doesn't have. The stand-in shows what the workspace puts on the
// map and lets a test click it at a position, or on a candidate.
vi.mock("@/features/map/map-view", () => ({
  MapView: ({ overlay, onMapClick, cursor }: MapViewProps) => (
    <div data-testid="map" data-cursor={cursor ?? ""}>
      <output data-testid="overlay">
        {JSON.stringify(overlay?.features.map((f) => f.properties))}
      </output>
      <button
        type="button"
        onClick={() =>
          onMapClick?.({ lng: 2.2945, lat: 48.8584, features: [] })
        }
      >
        click map
      </button>
      <button
        type="button"
        onClick={() =>
          onMapClick?.({
            lng: 0,
            lat: 0,
            features: [{ kind: "candidate", candidateId: "K-AI" }],
          })
        }
      >
        click ai candidate
      </button>
      <button
        type="button"
        onClick={() =>
          onMapClick?.({
            lng: 0,
            lat: 0,
            features: (overlay?.features ?? [])
              .map((f) => f.properties ?? {})
              .filter((p) => p.kind === "tool"),
          })
        }
      >
        click tool result
      </button>
    </div>
  ),
}))

class RO {
  observe() {}
  disconnect() {}
}
vi.stubGlobal("ResizeObserver", RO)

const CASE = makeCase().id
const INV = "01K6NV00000000000000000001"
const SUBJECT = makeEvidence().sha256
const PAGE = `/cases/${CASE}/geolocate/${INV}`
const mapConfig: MapConfig = { basemap: null, imagery: [], attribution: "" }

function investigation(
  over: Partial<InvestigationView> = {}
): InvestigationView {
  return {
    id: INV,
    case_id: CASE,
    subject_sha256: SUBJECT,
    subject_kind: "image",
    title: "frame.png",
    status: "open",
    mode: "autopilot",
    budget: { max_rounds: 8, max_tool_calls: 30, max_input_tokens: 400000 },
    used: { rounds: 0, tool_calls: 0, input_tokens: 0, output_tokens: 0 },
    skills: [],
    created_at: "2026-12-18T10:00:00Z",
    updated_at: "2026-12-18T10:00:00Z",
    ...over,
  }
}

function clue(over: Partial<ClueView> = {}): ClueView {
  return {
    id: "C1",
    investigation_id: INV,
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
    created_at: "2026-12-18T10:01:00Z",
    decided_at: null,
    ...over,
  }
}

function candidate(over: Partial<CandidateView> = {}): CandidateView {
  return {
    id: "K1",
    investigation_id: INV,
    geom: { type: "Point", coordinates: [2.2945, 48.8584] },
    radius_m: 250,
    label: "Tower",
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
    created_at: "2026-12-18T10:02:00Z",
    decided_at: null,
    ...over,
  }
}

const offer = (
  tool: string,
  title: string,
  approval: ToolOffer["approval"]
) => ({
  tool,
  title,
  approval,
  input_schema: {},
})
const toolBox: ToolBox = {
  mode: "autopilot",
  round: 0,
  outside_tools: "ask",
  rounds_left: 8,
  tool_calls_left: 30,
  input_tokens_left: 400000,
  tools: [
    offer("media_ocr", "OCR", "auto"),
    offer("geo_overpass", "Feature search", "auto"),
    offer("geo_streetview", "Street view", "needed"),
    offer("web_search", "Web search", "needed"),
  ],
}

function solver(over: Partial<SolverSummary["space"]> = {}): SolverSummary {
  return {
    digest: "d1",
    text: "",
    candidates: 0,
    conflicts: [],
    constraints: [],
    eliminated: [],
    ranked: [],
    space: {
      constrained: true,
      empty: false,
      area_km2: 312679.4,
      country_count: 1,
      ...over,
    },
  }
}

/** A small in-memory investigation behind the API routes the workspace uses. */
function backend(initial: Partial<GeointState> = {}) {
  const state: GeointState = {
    investigation: investigation(),
    clues: [],
    candidates: [],
    steps: [],
    steps_total: 0,
    ...initial,
  }
  const sent: Record<string, unknown[]> = {}
  /** What is saved of the checks, by candidate and clue. */
  const marks = new Map<string, CheckMarkView>()
  const record = (key: string, body: unknown) => (sent[key] ??= []).push(body)
  const addStep = (
    payload: Record<string, unknown>,
    over: Partial<StepView> = {}
  ) => {
    const seq = state.steps.length + 1
    state.steps.push({
      id: seq,
      investigation_id: INV,
      seq,
      kind: "operator",
      payload,
      run_id: null,
      job_id: null,
      ts: "2026-12-18T10:05:00Z",
      ...over,
    })
    state.steps_total = state.steps.length
    return state.steps.at(-1)!
  }
  if (!initial.steps) addStep({ action: "open" })
  /** Marks a candidate confirmed the way the server does. */
  const confirmed = (id: unknown, extra: Record<string, unknown> = {}) => {
    const found = state.candidates.find((c) => c.id === id)!
    found.status = "confirmed"
    found.entity_id = "geo-entity-1"
    state.investigation.status = "confirmed"
    addStep({
      action: "candidate.confirm",
      candidate_id: found.id,
      latitude: 48.8584,
      longitude: 2.2945,
      ...extra,
    })
    return found
  }
  const control = (name: string) =>
    http.post(api(`/geoint/investigations/:id/${name}`), () => {
      record("control", name)
      return HttpResponse.json(state.investigation)
    })
  let gets = 0
  const conversation: SessionView = {
    session: null,
    budget: {
      used_usd: 0,
      max_usd: 5,
      used_minutes: 0,
      max_minutes: 60,
      exhausted: null,
    },
  }
  server.use(
    http.get(api("/geoint/investigations/:id/session"), () =>
      HttpResponse.json(conversation)
    ),
    http.patch(
      api("/geoint/investigations/:id/session"),
      async ({ request }) => {
        const body = (await request.json()) as SessionBudgetIn
        record("session", body)
        Object.assign(conversation.budget, body)
        return HttpResponse.json(conversation)
      }
    ),
    http.delete(api("/geoint/investigations/:id/session"), () => {
      record("session", "end")
      conversation.session!.ended_at = "2026-12-18T11:00:00Z"
      return HttpResponse.json(conversation)
    }),
    http.get(api("/map/config"), () => HttpResponse.json(mapConfig)),
    http.get(api("/geoint/investigations/:id"), () => {
      gets += 1
      return HttpResponse.json(state)
    }),
    http.patch(api("/geoint/investigations/:id"), async ({ request }) => {
      const body = (await request.json()) as { status?: string }
      record("patch", body)
      if (body.status) state.investigation.status = body.status
      addStep({ action: "update", ...body })
      return HttpResponse.json(state.investigation)
    }),
    http.post(api("/geoint/investigations/:id/clues"), async ({ request }) => {
      const body = (await request.json()) as Partial<ClueView>
      record("clue", body)
      const added = clue({ ...body, id: `C${state.clues.length + 1}` })
      state.clues.push(added)
      addStep({ action: "clue.add", clue_ids: [added.id] })
      return HttpResponse.json(added, { status: 201 })
    }),
    http.post(api("/geoint/clues/:id/decide"), async ({ request, params }) => {
      const body = (await request.json()) as { status: string }
      record("decide", { id: params.id, ...body })
      const found = state.clues.find((c) => c.id === params.id)!
      found.status = body.status
      addStep({ action: `clue.${body.status.slice(0, -2)}`, clue_id: found.id })
      return HttpResponse.json(found)
    }),
    http.post(
      api("/geoint/investigations/:id/candidates"),
      async ({ request }) => {
        const body = (await request.json()) as Partial<CandidateView>
        record("candidate", body)
        const added = candidate({
          ...body,
          id: `K${state.candidates.length + 1}`,
        })
        state.candidates.push(added)
        addStep({ action: "candidate.add", candidate_ids: [added.id] })
        return HttpResponse.json(added, { status: 201 })
      }
    ),
    http.post(
      api("/geoint/candidates/:id/confirm"),
      async ({ request, params }) => {
        record("confirm", {
          id: params.id,
          ...((await request.json()) as object),
        })
        return HttpResponse.json(confirmed(params.id))
      }
    ),
    http.get(api("/geoint/candidates/:id/marks"), ({ params }) =>
      HttpResponse.json({
        items: [...marks.values()].filter((m) => m.candidate_id === params.id),
      })
    ),
    http.put(
      api("/geoint/candidates/:id/marks/:clue"),
      async ({ request, params }) => {
        const body = (await request.json()) as Required<CheckMarkIn>
        const [id, clueId] = [String(params.id), String(params.clue)]
        record("mark", { clue: clueId, ...body })
        const at = new Date().toISOString()
        const saved = {
          candidate_id: id,
          clue_id: clueId,
          ...body,
          marked_at: body.verdict ? at : null,
          updated_at: at,
        }
        marks.set(`${id}/${clueId}`, saved)
        return HttpResponse.json(saved)
      }
    ),
    http.post(
      api("/geoint/candidates/:id/confirm-with-bundle"),
      async ({ request, params }) => {
        record("bundle", {
          id: params.id,
          ...((await request.json()) as object),
        })
        const trail = {
          role: "trail",
          sha256: "7".repeat(64),
          mime: "application/json",
        }
        return HttpResponse.json({
          candidate: confirmed(params.id, {
            evidence_sha256: "8".repeat(64),
            bundle: [trail],
          }),
          bundle: {
            sha256: "8".repeat(64),
            parts: [{ ...trail, size: 10 }],
            left_out: [
              { role: "side_by_side", why: "no reference was picked" },
            ],
          },
        })
      }
    ),
    http.get(api("/geoint/investigations/:id/tools"), () =>
      HttpResponse.json(toolBox)
    ),
    http.get(api("/geoint/investigations/:id/space"), () =>
      HttpResponse.json({
        solver: state.solver,
        geometry: { type: "MultiPolygon", coordinates: [] },
      })
    ),
    ...[
      "run",
      "next",
      "pause",
      "resume",
      "cancel",
      "outside-tools/allow",
      "outside-tools/withdraw",
    ].map(control),
    http.post(
      api("/geoint/investigations/:id/held/release"),
      async ({ request }) => {
        record("release", await request.json())
        return HttpResponse.json(state.investigation)
      }
    ),
    http.post(
      api("/geoint/candidates/:id/reject"),
      async ({ request, params }) => {
        record("reject", {
          id: params.id,
          ...((await request.json()) as object),
        })
        const found = state.candidates.find((c) => c.id === params.id)!
        found.status = "rejected"
        addStep({ action: "candidate.reject", candidate_id: found.id })
        return HttpResponse.json(found)
      }
    ),
    http.post(
      api("/geoint/investigations/:id/feedback"),
      async ({ request }) => {
        const body = (await request.json()) as { text: string }
        record("feedback", body)
        return HttpResponse.json(
          addStep({ action: "feedback", text: body.text }),
          { status: 201 }
        )
      }
    )
  )
  return { state, sent, marks, addStep, conversation, gets: () => gets }
}

const overlayKinds = () =>
  (
    JSON.parse(screen.getByTestId("overlay").textContent ?? "[]") as {
      kind: string
    }[]
  ).map((p) => p.kind)

describe("Geolocate workspace, worked by hand (UI-006, GEO-010)", () => {
  beforeEach(() => {
    // jsdom lays nothing out: give the picture a size so a drag has somewhere to be.
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
      left: 0,
      top: 0,
      width: 200,
      height: 100,
      right: 200,
      bottom: 100,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    })
  })

  it("shows the three panes under the agent bar", async () => {
    backend({ clues: [clue()], candidates: [candidate()] })
    await renderApp(PAGE)
    const media = await screen.findByRole("region", { name: "Media" })
    expect(screen.getByRole("region", { name: "Map" })).toBeInTheDocument()
    const trail = screen.getByRole("region", { name: "Trail" })
    expect(
      within(media).getByRole("button", {
        name: "Clue: Blue sign, Checked by you",
      })
    ).toBeInTheDocument()
    expect(
      within(trail).getByText("Opened the investigation")
    ).toBeInTheDocument()

    const settings = screen.getByLabelText("Investigation settings")
    const agent = screen.getByRole("group", { name: "Agent" })
    expect(
      within(agent).getByRole("button", { name: "Autopilot", pressed: true })
    ).toBeInTheDocument()
    expect(within(agent).getByRole("button", { name: "Run" })).toBeEnabled()
    expect(
      within(agent).queryByRole("button", { name: "Pause" })
    ).not.toBeInTheDocument()
    expect(within(settings).getByText("0 of 8")).toBeInTheDocument()
    expect(within(settings).getByText("0 of 30")).toBeInTheDocument()
    expect(within(settings).getByText("0 of 400,000")).toBeInTheDocument()
    expect(
      await within(settings).findByText("AI use, whole case")
    ).toBeVisible()
    expect(within(settings).getByLabelText("AI for this case")).toHaveValue(
      "hosted"
    )
    expect(document.querySelector("[data-density=console]")).not.toBeNull()
  })

  it("adds a clue from a box dragged on the picture", async () => {
    const be = backend()
    const user = userEvent.setup()
    await renderApp(PAGE)
    const surface = await screen.findByTestId("subject-surface")
    fireEvent.pointerDown(surface, { clientX: 40, clientY: 25, button: 0 })
    fireEvent.pointerMove(surface, { clientX: 120, clientY: 70 })
    expect(screen.getByTestId("draft-box")).toBeInTheDocument()
    fireEvent.pointerUp(surface, { clientX: 120, clientY: 70 })

    const form = screen.getByRole("form", { name: "New clue" })
    expect(within(form).getByLabelText("Left")).toHaveValue("20")
    expect(within(form).getByLabelText("Bottom")).toHaveValue("70")
    await user.selectOptions(
      within(form).getByLabelText("Kind of clue"),
      "street_sign"
    )
    await user.type(within(form).getByLabelText("What you see"), "Blue sign")
    await user.click(within(form).getByRole("button", { name: "Add clue" }))

    expect(
      await screen.findByRole("button", {
        name: "Clue: Blue sign, Checked by you",
      })
    ).toBeInTheDocument()
    expect(be.sent.clue).toEqual([
      {
        type: "street_sign",
        summary: "Blue sign",
        value: {},
        bbox: [0.2, 0.25, 0.6, 0.7],
        confidence: 1,
      },
    ])
    expect(await screen.findByText("Added a clue")).toBeInTheDocument()
  })

  it("adds a clue by keyboard alone, keeping what was typed when the region changes", async () => {
    const be = backend()
    const user = userEvent.setup()
    await renderApp(PAGE)
    const add = await screen.findByRole("button", { name: "Add clue" })
    add.focus()
    await user.keyboard("{Enter}")
    const what = screen.getByLabelText("What you see")
    expect(what).toHaveFocus()
    await user.keyboard("Ulica Długa{Tab}10{Tab}20{Tab}5{Tab}50")
    expect(screen.getByRole("alert")).toHaveTextContent(/right past left/)
    expect(what).toHaveValue("Ulica Długa")
    await user.keyboard("{Shift>}{Tab}{/Shift}{Backspace}40{Enter}")
    await waitFor(() => expect(be.sent.clue).toHaveLength(1))
    expect(be.sent.clue[0]).toMatchObject({
      type: "text",
      summary: "Ulica Długa",
      value: { text: "Ulica Długa" },
      bbox: [0.1, 0.2, 0.4, 0.5],
    })
  })

  it("accepts and rejects clues, and says which are the agent's", async () => {
    const be = backend({
      clues: [
        clue({
          id: "C9",
          origin: "ai",
          status: "proposed",
          summary: "Cyrillic",
        }),
      ],
    })
    const user = userEvent.setup()
    await renderApp(PAGE)
    const clues = await screen.findByRole("list", { name: "Clues" })
    expect(within(clues).getByText("From the agent")).toBeInTheDocument()
    expect(within(clues).getByText("Not checked")).toBeInTheDocument()
    await user.click(
      within(clues).getByRole("button", { name: "Accept clue: Cyrillic" })
    )
    expect(await within(clues).findByText("Checked by you")).toBeInTheDocument()
    await user.click(
      within(clues).getByRole("button", { name: "Reject clue: Cyrillic" })
    )
    expect(await within(clues).findByText("Ruled out")).toBeInTheDocument()
    expect(be.sent.decide).toEqual([
      { id: "C9", status: "accepted" },
      { id: "C9", status: "rejected" },
    ])
  })

  it("adds a candidate with a click on the map, then confirms it", async () => {
    const be = backend({ clues: [clue()] })
    const user = userEvent.setup()
    await renderApp(PAGE)
    await user.click(
      await screen.findByRole("button", { name: "Add candidate" })
    )
    expect(screen.getByTestId("map")).toHaveAttribute(
      "data-cursor",
      "crosshair"
    )
    await user.click(screen.getByRole("button", { name: "click map" }))
    const form = screen.getByRole("form", { name: "New candidate" })
    expect(within(form).getByLabelText("Latitude, longitude")).toHaveValue(
      "48.85840, 2.29450"
    )
    expect(overlayKinds()).toContain("draft")
    await user.type(within(form).getByLabelText("Radius (m)"), "250")
    await user.type(within(form).getByLabelText("Name"), "Tower")
    await user.click(within(form).getByLabelText("Blue sign"))
    await user.click(
      within(form).getByRole("button", { name: "Save candidate" })
    )

    const list = await screen.findByRole("list", { name: "Candidates" })
    expect(be.sent.candidate).toEqual([
      {
        geom: { type: "Point", coordinates: [2.2945, 48.8584] },
        radius_m: 250,
        label: "Tower",
        confidence: 1,
        supports: ["C1"],
      },
    ])
    // The new candidate opens: status in words, its supporting clue, and the decision buttons.
    expect(within(list).getByText("Not checked")).toBeInTheDocument()
    expect(within(list).getByText("Good to")).toBeInTheDocument()
    expect(
      within(list).getByRole("button", { name: "Blue sign" })
    ).toBeInTheDocument()
    expect(overlayKinds()).not.toContain("draft")

    // It rests on a clue, so it is confirmed on the check screen, which leads back here.
    await user.click(
      within(list).getByRole("link", { name: "Confirm location" })
    )
    const confirm = await screen.findByRole("button", {
      name: "Confirm (1 left to judge)",
    })
    expect(confirm).toBeDisabled()
    expect(screen.getByLabelText(/Accuracy in metres/)).toHaveValue("250")
    await user.click(screen.getByRole("button", { name: "Same" }))
    await user.click(
      await screen.findByRole("button", { name: "Confirm Tower" })
    )
    const after = await screen.findByRole("list", { name: "Candidates" })
    expect(await within(after).findByText("Checked by you")).toBeInTheDocument()
    expect(be.sent.bundle).toEqual([
      {
        id: "K1",
        accuracy_m: 250,
        subject_box: [0.1, 0.1, 0.4, 0.3],
        reference_sha256: null,
        reference_box: null,
        note: "",
      },
    ])
    await user.click(within(after).getByRole("button", { name: /Tower/ }))
    expect(
      await screen.findByText("Confirmed the location")
    ).toBeInTheDocument()
    // Confirmed: no second confirmation, and links to where the finding now lives.
    expect(
      within(after).queryByRole("link", { name: "Confirm location" })
    ).not.toBeInTheDocument()
    expect(
      within(after).getByRole("link", { name: "Show on the case map" })
    ).toHaveAttribute("href", `/cases/${CASE}/map`)
    expect(
      within(after).getByRole("link", { name: "Open in the graph" })
    ).toHaveAttribute("href", `/cases/${CASE}/graph?root=geo-entity-1`)
    expect(
      within(after).getByRole("link", { name: "What else was here?" })
    ).toHaveAttribute(
      "href",
      expect.stringMatching(
        new RegExp(`^/cases/${CASE}/map/nearby\\?at=.*name=Tower`)
      )
    )
  })

  it("GEO-025: starts the run that works out when it was taken, once a place is confirmed", async () => {
    backend({
      investigation: investigation({ status: "confirmed" }),
      candidates: [candidate({ status: "confirmed", entity_id: "geo-1" })],
    })
    const asked: unknown[] = []
    server.use(
      http.post(
        api("/geoint/investigations/:id/chronolocate"),
        ({ params }) => {
          asked.push(params.id)
          return HttpResponse.json({ job_id: "J-WHEN" }, { status: 202 })
        }
      )
    )
    const user = userEvent.setup()
    const { router } = await renderApp(PAGE)
    const list = await screen.findByRole("list", { name: "Candidates" })
    await user.click(within(list).getByRole("button", { name: /Tower/ }))
    await user.click(
      within(list).getByRole("button", { name: "Work out when it was taken" })
    )
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${CASE}/jobs/J-WHEN`)
    )
    expect(asked).toEqual([INV])
  })

  it("refuses coordinates that aren't a place, by keyboard", async () => {
    const be = backend()
    const user = userEvent.setup()
    await renderApp(PAGE)
    await user.click(
      await screen.findByRole("button", { name: "Add candidate" })
    )
    const form = screen.getByRole("form", { name: "New candidate" })
    await user.type(within(form).getByLabelText("Latitude, longitude"), "95, 2")
    expect(within(form).getByRole("alert")).toHaveTextContent(
      /latitude, then longitude/
    )
    expect(
      within(form).getByRole("button", { name: "Save candidate" })
    ).toBeDisabled()
    await user.clear(within(form).getByLabelText("Latitude, longitude"))
    await user.type(
      within(form).getByLabelText("Latitude, longitude"),
      "51.5007, -0.1246{Enter}"
    )
    await waitFor(() => expect(be.sent.candidate).toHaveLength(1))
    expect(be.sent.candidate[0]).toMatchObject({
      geom: { type: "Point", coordinates: [-0.1246, 51.5007] },
      radius_m: null,
    })
  })

  it("shows a clicked candidate's supporting and contradicting clues, and rejects it", async () => {
    const be = backend({
      clues: [clue(), clue({ id: "C2", summary: "Palm trees", bbox: null })],
      candidates: [
        candidate({
          id: "K-AI",
          origin: "ai",
          label: "Lisbon",
          rank: 1,
          score: 0.72,
          reasoning: "Tram and tiles",
          supports: ["C1"],
          contradicts: ["C2"],
        }),
      ],
    })
    const user = userEvent.setup()
    await renderApp(PAGE)
    await user.click(
      await screen.findByRole("button", { name: "click ai candidate" })
    )
    const list = screen.getByRole("list", { name: "Candidates" })
    expect(within(list).getByText("From the agent")).toBeInTheDocument()
    expect(within(list).getByText("#1")).toBeInTheDocument()
    expect(within(list).getAllByText(/0\.72/)).toHaveLength(2)
    expect(within(list).getByText("Tram and tiles")).toBeInTheDocument()
    const supporting = within(list).getByText("Supporting clues").parentElement!
    expect(
      within(supporting).getByRole("button", { name: "Blue sign" })
    ).toBeInTheDocument()
    const contradicting = within(list).getByText(
      "Contradicting clues"
    ).parentElement!
    await user.click(
      within(contradicting).getByRole("button", { name: "Palm trees" })
    )
    // Picking a clue there selects it in the media pane.
    const clues = screen.getByRole("list", { name: "Clues" })
    expect(
      within(clues).getByRole("button", { name: /Palm trees/, pressed: true })
    ).toBeInTheDocument()

    await user.click(within(list).getByRole("button", { name: "Reject" }))
    await user.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", {
        name: "Reject candidate",
      })
    )
    // It leaves the shortlist and stays on record beside it.
    await user.click(
      await screen.findByRole("button", { name: /Ruled out\s*1/ })
    )
    const out = screen.getByRole("list", { name: "Ruled out candidates" })
    expect(within(out).getByText("Ruled out")).toBeInTheDocument()
    expect(be.sent.reject).toEqual([{ id: "K-AI" }])
  })

  it("draws an area as a within or not-within constraint, kept as a clue", async () => {
    const be = backend()
    const user = userEvent.setup()
    await renderApp(PAGE)
    await user.click(await screen.findByRole("button", { name: "Draw area" }))
    const form = screen.getByRole("form", { name: "New area" })
    const save = within(form).getByRole("button", { name: "Save area" })
    // Two corners by clicking, the third typed.
    await user.click(screen.getByRole("button", { name: "click map" }))
    await user.click(screen.getByRole("button", { name: "click map" }))
    expect(save).toBeDisabled()
    const corners = within(form).getByLabelText(/^Corners/)
    expect(corners).toHaveValue("48.85840, 2.29450\n48.85840, 2.29450")
    await user.click(
      within(form).getByRole("button", { name: "Undo last corner" })
    )
    await user.type(corners, "{Enter}48.9, 2.5{Enter}48.7, 2.4")
    await user.click(
      within(form).getByRole("button", { name: "It is not here" })
    )
    await user.type(
      within(form).getByLabelText(/^Why/),
      "Wrong bank of the river"
    )
    await user.click(save)

    await waitFor(() => expect(be.sent.clue).toHaveLength(1))
    expect(be.sent.clue[0]).toEqual({
      type: "other",
      summary: "Wrong bank of the river",
      value: {},
      confidence: 1,
      constraints: [
        {
          kind: "not_within",
          value: {
            type: "Polygon",
            coordinates: [
              [
                [2.2945, 48.8584],
                [2.5, 48.9],
                [2.4, 48.7],
                [2.2945, 48.8584],
              ],
            ],
          },
        },
      ],
    })
    const media = screen.getByRole("region", { name: "Media" })
    expect(
      await within(media).findByText("Wrong bank of the river")
    ).toBeInTheDocument()
    await waitFor(() => expect(overlayKinds()).toContain("constraint"))
  })

  it("keeps a note for the next round in the trail", async () => {
    const be = backend()
    const user = userEvent.setup()
    await renderApp(PAGE)
    const box = await screen.findByLabelText("Note for the next round", {
      selector: "textarea",
    })
    await user.type(box, "Left-hand traffic, ignore Europe")
    await user.click(screen.getByRole("button", { name: "Add note" }))
    const trail = screen.getByRole("region", { name: "Trail" })
    expect(
      await within(trail).findByText("Left-hand traffic, ignore Europe")
    ).toBeInTheDocument()
    expect(be.sent.feedback).toEqual([
      { text: "Left-hand traffic, ignore Europe" },
    ])
    expect(box).toHaveValue("")
  })

  it("is read-only once closed, and reopens", async () => {
    const be = backend({
      investigation: investigation({ status: "closed" }),
      clues: [clue()],
      candidates: [candidate()],
    })
    const user = userEvent.setup()
    await renderApp(PAGE)
    expect(
      await screen.findByRole("button", { name: "Add clue" })
    ).toBeDisabled()
    expect(screen.getByRole("button", { name: "Add candidate" })).toBeDisabled()
    expect(screen.getByRole("button", { name: "Draw area" })).toBeDisabled()
    expect(screen.getByRole("button", { name: "Add note" })).toBeDisabled()
    expect(screen.queryByRole("button", { name: /^Reject clue/ })).toBeNull()
    await user.click(screen.getByRole("button", { name: /Tower/ }))
    expect(
      screen.queryByRole("button", { name: "Confirm location" })
    ).toBeNull()

    await user.click(
      screen.getByRole("button", { name: "Reopen investigation" })
    )
    expect(
      await screen.findByRole("button", { name: "Close investigation" })
    ).toBeInTheDocument()
    expect(be.sent.patch).toEqual([{ status: "open" }])
    expect(screen.getByRole("button", { name: "Add clue" })).toBeEnabled()
  })

  it("refreshes when an agent run reports a change through the geoint event", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      const be = backend()
      be.addStep({ tool: "media_ocr" }, { kind: "tool_call", job_id: "JOB1" })
      await renderApp(PAGE)
      expect(await screen.findByText("Started OCR")).toBeInTheDocument()
      await waitFor(() => expect(FakeEventSource.instances).toHaveLength(1))
      const source = FakeEventSource.latest()
      expect(source.url).toBe("/api/jobs/JOB1/events")

      // The job's replayed history doesn't refetch; a live event for this investigation does.
      const before = be.gets()
      source.emit({ id: 1, type: "geoint", payload: { investigation_id: INV } })
      await vi.advanceTimersByTimeAsync(2000)
      expect(be.gets()).toBe(before)
      source.emit({
        id: 2,
        type: "geoint",
        payload: { investigation_id: "other" },
      })
      expect(be.gets()).toBe(before)

      be.state.clues.push(
        clue({
          id: "C7",
          origin: "ai",
          status: "proposed",
          summary: "Cyrillic",
        })
      )
      source.emit({
        id: 3,
        type: "geoint",
        payload: { investigation_id: INV, what: "clues", ids: ["C7"] },
      })
      expect(await screen.findByText("Cyrillic")).toBeInTheDocument()
      source.emit({
        id: 4,
        type: "job_status",
        payload: { status: "succeeded" },
      })
      expect(source.closed).toBe(true)
    } finally {
      vi.useRealTimers()
    }
  })

  it("resizes the panes from the keyboard and remembers the width", async () => {
    backend()
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
      width: 1200,
    } as DOMRect)
    const user = userEvent.setup()
    await renderApp(PAGE)
    const divider = await screen.findByRole("separator", {
      name: "Resize the media pane",
    })
    const before = Number(divider.getAttribute("aria-valuenow"))
    divider.focus()
    await user.keyboard("{ArrowLeft}")
    expect(Number(divider.getAttribute("aria-valuenow"))).toBe(before - 24)
    expect(window.localStorage.getItem("heimdall:geolocate.pane.media")).toBe(
      String(before - 24)
    )
    await user.keyboard("{Home}")
    expect(divider).toHaveAttribute("aria-valuenow", "260")
  })

  it("says so when the investigation belongs to another case", async () => {
    backend({
      investigation: investigation({ case_id: "01K6CASE000000000000000099" }),
    })
    await renderApp(PAGE)
    expect(
      await screen.findByText("Investigation not available")
    ).toBeInTheDocument()
  })
})

describe("A video in the workspace (GEO-019)", () => {
  const [EARLY, LATE] = ["e".repeat(64), "f".repeat(64)]
  const opened = (sha: string, at: number): StepView => ({
    id: at,
    investigation_id: INV,
    seq: at,
    kind: "tool_result",
    payload: {
      tool: "media_watch",
      status: "succeeded",
      input: { media_sha256: SUBJECT, frames: 1 },
      results: [
        {
          payload: { media_sha256: SUBJECT, sheet_sha256: sha, times_s: [at] },
        },
      ],
    },
    run_id: null,
    job_id: null,
    ts: "2026-12-18T10:05:00Z",
  })
  const video = () =>
    backend({
      investigation: investigation({ subject_kind: "video" }),
      steps: [opened(LATE, 75), opened(EARLY, 15)],
      steps_total: 2,
      clues: [
        clue({
          id: "C1",
          summary: "Station sign",
          frame_sha256: LATE,
          value: { at_s: 75 },
        }),
        clue({
          id: "C2",
          type: "audio",
          summary: "Says Opole",
          bbox: null,
          value: { at_s: 12, quote: "Opole" },
        }),
      ],
    })

  it("offers a language's speech model in the trail (AI-019)", async () => {
    const heard = {
      ...opened(EARLY, 1),
      payload: {
        tool: "media_transcribe",
        status: "succeeded",
        input: { media_sha256: SUBJECT },
        results: [
          {
            payload: transcript({
              media_sha256: SUBJECT,
              own_model: "missing",
              language_models: [BENGALI],
            }),
          },
        ],
      },
    }
    backend({
      investigation: investigation({ subject_kind: "video" }),
      steps: [heard],
      steps_total: 1,
    })
    await renderApp(PAGE)
    expect(
      await screen.findByRole("button", { name: "Download and transcribe" })
    ).toBeInTheDocument()
  })

  it("shows the opened frames in order, filters the clues by one, and plays from its moment", async () => {
    video()
    const user = userEvent.setup()
    await renderApp(PAGE)
    const strip = await screen.findByRole("list", { name: "Opened frames" })
    expect(
      within(strip)
        .getAllByRole("button")
        .map((b) => b.getAttribute("aria-label"))
    ).toEqual(["Frame at 0:15.0", "Frame at 1:15.0, 1 clue"])
    const player = screen.getByLabelText<HTMLVideoElement>("Subject video")
    const list = screen.getByRole("list", { name: "Clues" })
    expect(within(list).getByText("0:12.0")).toBeInTheDocument()

    await user.click(
      within(strip).getByRole("button", { name: /Frame at 1:15/ })
    )
    expect(screen.getByAltText("Frame of the video")).toHaveAttribute(
      "src",
      expect.stringContaining(LATE)
    )
    expect(player.currentTime).toBe(75)
    expect(screen.queryByText("Says Opole")).not.toBeInTheDocument()
    expect(
      screen.getByRole("button", { name: /^Clue: Station sign/ })
    ).toBeInTheDocument()

    // A clue that was heard has no picture; the player goes to where it is said.
    await user.click(screen.getByRole("button", { name: "Show all" }))
    await user.click(screen.getByRole("button", { name: /^Audio.*Says Opole/ }))
    expect(player.currentTime).toBe(12)
    expect(screen.queryByAltText("Frame of the video")).not.toBeInTheDocument()
  })

  it("adds a clue on the frame that is shown", async () => {
    const be = video()
    const user = userEvent.setup()
    await renderApp(PAGE)
    await user.click(
      await screen.findByRole("button", { name: "Frame at 0:15.0" })
    )
    expect(screen.getByText("No clues on this frame yet.")).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Add clue" }))
    const form = screen.getByRole("form", { name: "New clue" })
    await user.type(within(form).getByLabelText("What you see"), "Blue tram")
    for (const [name, value] of [
      ["Left", "10"],
      ["Top", "10"],
      ["Right", "50"],
      ["Bottom", "50"],
    ])
      await user.type(within(form).getByLabelText(name), value)
    await user.click(within(form).getByRole("button", { name: "Add clue" }))
    await waitFor(() =>
      expect(be.sent.clue).toMatchObject([
        {
          frame_sha256: EARLY,
          bbox: [0.1, 0.1, 0.5, 0.5],
          value: { text: "Blue tram", at_s: 15 },
        },
      ])
    )
  })
})

describe("Geolocate entry points (UI-006)", () => {
  const item = makeEvidence()

  function evidence() {
    server.use(
      http.get(api("/cases/:id/evidence"), () =>
        HttpResponse.json({ items: [item], next_cursor: null })
      )
    )
  }

  it("opens a new investigation from the Evidence tab", async () => {
    evidence()
    backend()
    const created: unknown[] = []
    server.use(
      http.get(api("/cases/:id/geoint/investigations"), ({ request }) => {
        expect(new URL(request.url).searchParams.get("subject_sha256")).toBe(
          item.sha256
        )
        return HttpResponse.json({ items: [] })
      }),
      http.post(
        api("/cases/:id/geoint/investigations"),
        async ({ request }) => {
          created.push(await request.json())
          return HttpResponse.json(investigation(), { status: 201 })
        }
      )
    )
    const user = userEvent.setup()
    const { router } = await renderApp(`/cases/${CASE}/evidence?view=list`)
    await user.click(
      await screen.findByRole("button", {
        name: "Start: Work out where it was taken",
      })
    )
    await waitFor(() => expect(router.state.location.pathname).toBe(PAGE))
    expect(created).toEqual([{ subject_sha256: item.sha256 }])
    expect(
      await screen.findByRole("region", { name: "Media" })
    ).toBeInTheDocument()
  })

  it("reopens the investigation already running on the item instead of starting another", async () => {
    evidence()
    backend()
    server.use(
      http.get(api("/cases/:id/geoint/investigations"), () =>
        HttpResponse.json({
          items: [
            investigation({
              id: "01K6NV00000000000000000009",
              status: "closed",
            }),
            investigation(),
          ],
        })
      )
    )
    const user = userEvent.setup()
    const { router } = await renderApp(`/cases/${CASE}/evidence?view=list`)
    await user.click(
      await screen.findByRole("button", {
        name: "Start: Work out where it was taken",
      })
    )
    await waitFor(() => expect(router.state.location.pathname).toBe(PAGE))
  })

  it("isn't offered for files that aren't images or video", async () => {
    server.use(
      http.get(api("/cases/:id/evidence"), () =>
        HttpResponse.json({
          items: [
            makeEvidence({ mime: "application/pdf", original_name: "log.pdf" }),
          ],
          next_cursor: null,
        })
      )
    )
    await renderApp(`/cases/${CASE}/evidence?view=list`)
    expect(await screen.findByText("Download")).toBeInTheDocument()
    expect(
      await screen.findByText("No tool takes this kind of file yet.")
    ).toBeInTheDocument()
    expect(screen.queryByText("Work out where it was taken")).toBeNull()
  })
})

describe("Geolocate workspace with the agent (UI-006, GEO-011, GEO-012)", () => {
  const WAIT = { detail: "", tools: [], since: "2026-12-22T10:00:00Z" }
  const call = (over: Partial<ToolCall> = {}): ToolCall => ({
    id: "T1",
    round: 1,
    tool: "web_search",
    input: { query: "Harbour Café" },
    reason: "The shop sign is readable",
    outside: true,
    state: "held",
    ...over,
  })
  const controls = () => screen.getByRole("group", { name: "Agent" })

  it("runs the agent and switches the mode", async () => {
    const be = backend()
    const user = userEvent.setup()
    await renderApp(PAGE)
    await screen.findByRole("region", { name: "Trail" })
    await user.click(within(controls()).getByRole("button", { name: "Run" }))
    await waitFor(() => expect(be.sent.control).toEqual(["run"]))
    await user.click(
      within(controls()).getByRole("button", { name: "Next round" })
    )
    await waitFor(() => expect(be.sent.control).toEqual(["run", "next"]))
    await user.click(within(controls()).getByRole("button", { name: "Step" }))
    await waitFor(() => expect(be.sent.patch).toEqual([{ mode: "step" }]))
  })

  it("pauses and stops a running agent, and says what it does", async () => {
    const be = backend({
      investigation: investigation({
        status: "running",
        agent: {
          phase: "tools",
          round: 2,
          round_job_id: "R2",
          calls: [
            call({ tool: "media_ocr", state: "running", job_id: "T-JOB" }),
          ],
        },
      }),
    })
    const user = userEvent.setup()
    await renderApp(PAGE)
    expect(
      await screen.findByText("Round 2 is waiting for OCR.")
    ).toBeInTheDocument()
    expect(
      within(controls()).queryByRole("button", { name: "Run" })
    ).not.toBeInTheDocument()
    // The tool in flight has its stream before the trail names its job.
    await waitFor(() =>
      expect(FakeEventSource.latest().url).toBe("/api/jobs/T-JOB/events")
    )
    await user.click(within(controls()).getByRole("button", { name: "Pause" }))
    await waitFor(() => expect(be.sent.control).toEqual(["pause"]))
    await user.click(within(controls()).getByRole("button", { name: "Stop" }))
    await waitFor(() => expect(be.sent.control).toEqual(["pause", "cancel"]))
  })

  it("raises a spent budget and goes on", async () => {
    const be = backend({
      investigation: investigation({
        status: "waiting",
        used: { rounds: 8, tool_calls: 4, input_tokens: 90000 },
        agent: {
          phase: "idle",
          round: 8,
          wait: { ...WAIT, reason: "budget.rounds", detail: "8 of 8 rounds" },
        },
      }),
    })
    const user = userEvent.setup()
    await renderApp(PAGE)
    await user.click(
      await screen.findByRole("button", { name: "Raise the budget" })
    )
    const dialog = await screen.findByRole("dialog")
    const rounds = within(dialog).getByLabelText(/^Rounds/)
    await user.clear(rounds)
    await user.type(rounds, "0")
    expect(within(dialog).getByRole("alert")).toHaveTextContent(
      "Rounds: a whole number from 1 to 100."
    )
    await user.clear(rounds)
    await user.type(rounds, "12")
    await user.click(
      within(dialog).getByRole("button", { name: "Save and continue" })
    )
    await waitFor(() => expect(be.sent.control).toEqual(["resume"]))
    expect(be.sent.patch).toEqual([
      {
        budget: {
          max_rounds: 12,
          max_tool_calls: 30,
          max_input_tokens: 400000,
        },
      },
    ])
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument()
    )
  })

  it("raises the dollars of one a rule started, which works in rounds (CORE-016)", async () => {
    const be = backend({
      investigation: investigation({
        status: "waiting",
        agent: {
          phase: "idle",
          round: 4,
          wait: {
            ...WAIT,
            reason: "budget.usd" as Wait["reason"],
            detail: "$2.02 of $2.00 used",
          },
        },
      }),
    })
    Object.assign(be.conversation.budget, { used_usd: 2.02, max_usd: 2 })
    const user = userEvent.setup()
    await renderApp(PAGE)
    const facts = await screen.findByLabelText("Investigation settings")
    expect(within(facts).getByText("Rounds")).toBeInTheDocument()
    await user.click(
      await screen.findByRole("button", { name: "Raise the budget" })
    )
    const dialog = await screen.findByRole("dialog")
    expect(within(dialog).queryByLabelText(/^Minutes/)).toBeNull()
    const usd = within(dialog).getByLabelText(/^Dollars/)
    expect(usd).toHaveValue("2")
    await user.clear(usd)
    await user.type(usd, "4")
    await user.click(
      within(dialog).getByRole("button", { name: "Save and continue" })
    )
    await waitFor(() => expect(be.sent.control).toEqual(["resume"]))
    expect(be.sent.session).toEqual([{ max_usd: 4 }])
    expect(be.sent.patch).toBeUndefined()
  })

  it("shows and raises the budget of a conversation, and ends it (AI-012)", async () => {
    const be = backend({
      investigation: investigation({
        status: "waiting",
        agent: {
          phase: "idle",
          round: 4,
          wait: {
            ...WAIT,
            reason: "budget.usd" as Wait["reason"],
            detail: "$5.02 of $5.00 used",
          },
        },
      }),
    })
    be.conversation.session = {
      id: "S1",
      model: "claude-opus-5-6",
      messages: 12,
      created_at: "2026-12-18T10:00:00Z",
      ended_at: null,
      ended_why: null,
    }
    Object.assign(be.conversation.budget, { used_usd: 5.02, used_minutes: 7.9 })
    const user = userEvent.setup()
    await renderApp(PAGE)
    const facts = await screen.findByLabelText("Investigation settings")
    expect(await within(facts).findByText("$5.02 of $5.00")).toBeInTheDocument()
    expect(within(facts).getByText("7 of 60")).toBeInTheDocument()
    expect(within(facts).queryByText("Rounds")).not.toBeInTheDocument()

    await user.click(screen.getByRole("button", { name: "Raise the budget" }))
    let dialog = await screen.findByRole("dialog")
    const usd = within(dialog).getByLabelText(/^Dollars/)
    await user.clear(usd)
    await user.type(usd, "lots")
    expect(within(dialog).getByRole("alert")).toHaveTextContent(
      "Dollars: an amount from 0 to 10,000."
    )
    await user.clear(usd)
    await user.type(usd, "$7.50")
    await user.click(
      within(dialog).getByRole("button", { name: "Save and continue" })
    )
    await waitFor(() => expect(be.sent.control).toEqual(["resume"]))
    expect(be.sent.session).toEqual([{ max_usd: 7.5, max_minutes: 60 }])
    expect(be.sent.patch).toBeUndefined()
    expect(await within(facts).findByText("$5.02 of $7.50")).toBeInTheDocument()

    await user.click(screen.getByRole("button", { name: "Edit budget" }))
    dialog = await screen.findByRole("dialog")
    await user.click(
      within(dialog).getByRole("button", { name: "End conversation" })
    )
    await waitFor(() => expect(be.sent.session?.at(-1)).toBe("end"))
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument()
    )
  })

  it("doesn't start the agent while AI is off for the case, and changes the policy", async () => {
    backend()
    const sent: unknown[] = []
    let policy: "disabled" | "local_only" = "disabled"
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ llm_policy: policy }))
      ),
      http.patch(api("/cases/:id"), async ({ request }) => {
        sent.push(await request.json())
        policy = "local_only"
        return HttpResponse.json(makeCase({ llm_policy: policy }))
      })
    )
    const user = userEvent.setup()
    await renderApp(PAGE)
    expect(
      await screen.findByText(
        "AI is off for this case, so the agent can't run."
      )
    ).toBeInTheDocument()
    expect(
      within(controls()).getByRole("button", { name: "Run" })
    ).toBeDisabled()
    await user.selectOptions(
      screen.getByLabelText("AI for this case"),
      "Local model only"
    )
    await waitFor(() =>
      expect(
        within(controls()).getByRole("button", { name: "Run" })
      ).toBeEnabled()
    )
    expect(sent).toEqual([{ llm_policy: "local_only" }])
  })

  it("asks once for outside tools, naming what each call sends", async () => {
    const be = backend({
      investigation: investigation({
        status: "waiting",
        agent: {
          phase: "tools",
          round: 1,
          outside_tools: "ask",
          calls: [
            call(),
            call({
              id: "T2",
              tool: "geo_streetview",
              input: { evidence_sha256: SUBJECT },
            }),
          ],
          wait: { ...WAIT, reason: "outside_tools", tools: ["web_search"] },
        },
      }),
    })
    const user = userEvent.setup()
    await renderApp(PAGE)
    const prompt = await screen.findByRole("region", {
      name: "Allow outside tools",
    })
    expect(await within(prompt).findByText("Web search")).toBeInTheDocument()
    expect(within(prompt).getByText("query: Harbour Café")).toBeInTheDocument()
    expect(
      within(prompt).getByAltText("Picture this call sends")
    ).toHaveAttribute("src", expect.stringContaining(SUBJECT))
    expect(prompt).toHaveTextContent(/for these tools: Street view, Web search/)
    // Going on without them is this prompt's to offer, so the bar doesn't.
    expect(
      within(controls()).queryByRole("button", { name: /Continue|Next round/ })
    ).not.toBeInTheDocument()
    await user.click(
      within(prompt).getByRole("button", { name: "Allow outside tools" })
    )
    await waitFor(() =>
      expect(be.sent.control).toEqual(["outside-tools/allow"])
    )
    await user.click(
      within(prompt).getByRole("button", { name: "Go on without them" })
    )
    await waitFor(() =>
      expect(be.sent.control).toEqual(["outside-tools/allow", "resume"])
    )
  })

  it("asks before a call sends private details, naming them (AI-013)", async () => {
    const held = (id: string, kind: string, value: string, input: object) => ({
      ...call({ id, outside: false, input: input as Record<string, unknown> }),
      private: [{ kind, value, field: "query" }],
    })
    const be = backend({
      investigation: investigation({
        status: "waiting",
        agent: {
          phase: "tools",
          round: 1,
          outside_tools: "allowed",
          calls: [
            held("1.1", "name", "Jane Doering", { query: "jane doering" }),
            held("1.2", "evidence", SUBJECT, { evidence_sha256: SUBJECT }),
          ],
          wait: {
            ...WAIT,
            reason: "private_values" as never,
            tools: ["web_search"],
          },
        },
      }),
    })
    const user = userEvent.setup()
    await renderApp(PAGE)
    const prompt = await screen.findByRole("region", {
      name: "Private details",
    })
    expect(within(prompt).getByText("Name: Jane Doering")).toBeInTheDocument()
    expect(within(prompt).getByText("query: jane doering")).toBeInTheDocument()
    expect(
      within(prompt).getByAltText("Picture this call sends")
    ).toBeInTheDocument()
    expect(
      screen.queryByRole("region", { name: "Allow outside tools" })
    ).not.toBeInTheDocument()
    expect(
      within(controls()).queryByRole("button", { name: /Continue|Next round/ })
    ).not.toBeInTheDocument()
    const [first] = within(prompt).getAllByRole("button", { name: /^Send it/ })
    await user.click(first)
    await waitFor(() => expect(be.sent.release).toEqual([{ calls: ["1.1"] }]))
    await user.click(
      within(prompt).getByRole("button", { name: "Go on without them" })
    )
    await waitFor(() => expect(be.sent.control).toEqual(["resume"]))
  })

  it("withdraws outside tools", async () => {
    const be = backend({
      investigation: investigation({
        agent: {
          outside_tools: "allowed",
          outside_tools_allowed_at: "2026-12-22T09:00:00Z",
        },
      }),
    })
    const user = userEvent.setup()
    await renderApp(PAGE)
    await user.click(await screen.findByRole("button", { name: "Withdraw" }))
    await waitFor(() =>
      expect(be.sent.control).toEqual(["outside-tools/withdraw"])
    )
  })

  it("heads the trail by round, with a tool's evidence", async () => {
    const be = backend()
    be.addStep({ round: 1, reasoning: "A harbour" }, { kind: "triage" })
    be.addStep(
      {
        round: 1,
        tool: "geo_streetview",
        status: "succeeded",
        summary: "1 view",
        results: [],
        results_total: 0,
        evidence: [
          { sha256: "a".repeat(64), mime: "image/png", size: 1 },
          { sha256: "b".repeat(64), mime: "text/html", size: 1 },
        ],
      },
      { kind: "tool_result" }
    )
    be.addStep({ round: 2, reasoning: "Baltic" }, { kind: "round" })
    await renderApp(PAGE)
    const trail = await screen.findByRole("region", { name: "Trail" })
    expect(
      within(trail)
        .getAllByRole("heading", { level: 3 })
        .map((h) => h.textContent)
    ).toEqual(["Round 1", "Round 2"])
    expect(within(trail).getByText("First look")).toBeInTheDocument()
    expect(
      await within(trail).findByText("Result from Street view")
    ).toBeInTheDocument()
    expect(
      within(trail).getByRole("link", { name: "Evidence aaaaaaaa" })
    ).toHaveAttribute("href", expect.stringContaining("a".repeat(64)))
    expect(
      within(trail).getByRole("link", { name: "bbbbbbbb" })
    ).toBeInTheDocument()
  })

  it("draws the space and what the tools found, reading a cut result from its job", async () => {
    const hit = (osm_id: number) => ({
      osm_type: "node",
      osm_id,
      lat: 54 + osm_id / 100,
      lon: 18,
      tags: { man_made: "crane", name: `Crane ${osm_id}` },
      url: `https://www.openstreetmap.org/node/${osm_id}`,
    })
    const be = backend({ solver: solver() })
    be.addStep(
      {
        round: 1,
        call_id: "T1",
        tool: "geo_overpass",
        status: "succeeded",
        results: [{ kind: "osm", payload: hit(1) }],
        results_total: 3,
        evidence: [],
        job_id: "OSM",
      },
      { kind: "tool_result", job_id: "OSM" }
    )
    server.use(
      http.get(api("/jobs/OSM/results"), () =>
        HttpResponse.json(
          [1, 2, 3].map((n) => ({
            id: String(n),
            run_id: "R",
            kind: "osm",
            payload: hit(n),
            created_at: "2026-12-22T10:00:00Z",
          }))
        )
      )
    )
    const user = userEvent.setup()
    await renderApp(PAGE)
    await waitFor(() =>
      expect(overlayKinds()).toEqual(["space", "tool", "tool", "tool"])
    )
    expect(
      screen.getByText("312,679 km² left in 1 country")
    ).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "click tool result" }))
    const card = screen.getByRole("complementary", { name: "On the map" })
    expect(within(card).getByText("Crane 1, crane")).toBeInTheDocument()
    expect(
      within(card).getByRole("link", { name: "Open the source" })
    ).toHaveAttribute("href", "https://www.openstreetmap.org/node/1")

    const layers = screen.getByRole("group", { name: "Tool layers" })
    await user.click(
      within(layers).getByRole("button", { name: "OpenStreetMap hits" })
    )
    expect(overlayKinds()).toEqual(["space"])
    expect(
      within(layers).queryByRole("button", { name: "Sun" })
    ).not.toBeInTheDocument()
  })

  const bar = (name: string) => {
    const row = screen.getByRole("button", { name: new RegExp(name) })
    const track = within(row).getByTestId("score-bar")
    return (track.firstElementChild as HTMLElement).style.width
  }

  it("draws a weak best candidate's score as weak (UI-009)", async () => {
    backend({
      clues: [clue({ id: "C1" }), clue({ id: "C2" }), clue({ id: "C3" })],
      candidates: [
        candidate({ id: "K1", label: "Gdansk", rank: 1, score: 1 }),
        candidate({ id: "K2", label: "Riga", rank: 2, score: -0.4 }),
      ],
    })
    await renderApp(PAGE)
    await screen.findByRole("list", { name: "Candidates" })
    expect(bar("Gdansk")).toBe("25%")
    expect(bar("Riga")).toBe("0%")
  })

  it("splits the shortlist from what was ruled out, and says why", async () => {
    backend({
      clues: [clue({ id: "C1", summary: "Polish road sign" })],
      candidates: [
        candidate({
          id: "K1",
          label: "Gdansk",
          rank: 1,
          score: 2,
          score_parts: { support: 2.5, challenge: -0.5 },
          ai_meta: {
            lead: "https://example.org/a",
            lead_title: "Harbour news",
            lead_evidence: "c".repeat(64),
          },
        }),
        candidate({
          id: "K-AI",
          origin: "ai",
          label: "Riga",
          status: "eliminated",
          eliminated_by: "C1#0:country_in",
        }),
      ],
    })
    const user = userEvent.setup()
    await renderApp(PAGE)
    const short = await screen.findByRole("list", { name: "Candidates" })
    expect(within(short).queryByText("Riga")).not.toBeInTheDocument()
    expect(within(short).getByText("Web lead")).toBeInTheDocument()
    // One clue that stands and full certainty make 2 the most a place could score.
    expect(bar("Gdansk")).toBe("100%")
    await user.click(within(short).getByRole("button", { name: /Gdansk/ }))
    expect(within(short).getByText(/Clues for it \+2\.50/)).toHaveTextContent(
      "Challenge pass −0.50"
    )
    expect(
      within(short).getByRole("link", { name: "Saved page" })
    ).toBeInTheDocument()
    // One clicked on the map opens in the list it is in.
    await user.click(screen.getByRole("button", { name: "click ai candidate" }))
    const out = await screen.findByRole("list", {
      name: "Ruled out candidates",
    })
    expect(
      within(out).getByText(/not in the countries it allows/)
    ).toHaveTextContent("Polish road sign")
  })

  it("confirms a place without clues in the dialog, with the regions and the reference that were compared", async () => {
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
      left: 0,
      top: 0,
      width: 200,
      height: 100,
    } as DOMRect)
    const view = "a".repeat(64)
    const be = backend({ candidates: [candidate({ id: "K1" })] })
    be.addStep(
      {
        tool: "geo_streetview",
        status: "succeeded",
        results: [],
        results_total: 0,
        evidence: [{ sha256: view, mime: "image/png", size: 1 }],
      },
      { kind: "tool_result" }
    )
    // A crop the agent made of the subject, which the case lists on its second page.
    const crop = "b".repeat(64)
    be.addStep(
      {
        tool: "media_crop",
        status: "succeeded",
        results: [],
        results_total: 0,
        evidence: [{ sha256: crop, mime: "image/png", size: 1 }],
      },
      { kind: "tool_result" }
    )
    server.use(
      http.get(api("/cases/:id/evidence"), ({ request }) =>
        HttpResponse.json({
          items: new URL(request.url).searchParams.get("cursor")
            ? [
                makeEvidence({
                  sha256: crop,
                  original_name: "crop.png",
                  derived_from_sha256: SUBJECT,
                }),
              ]
            : [
                makeEvidence(),
                makeEvidence({
                  sha256: "d".repeat(64),
                  original_name: "quay.jpg",
                }),
                makeEvidence({
                  sha256: "e".repeat(64),
                  original_name: "side.png",
                  transform: { tool: "heimdall-geoint", op: "side_by_side" },
                }),
              ],
          next_cursor: new URL(request.url).searchParams.get("cursor")
            ? null
            : "p2",
        })
      )
    )
    const user = userEvent.setup()
    await renderApp(PAGE)
    await user.click(await screen.findByRole("button", { name: /Tower/ }))
    await user.click(screen.getByRole("button", { name: "Confirm location" }))
    const dialog = await screen.findByRole("dialog")
    // The tools' pictures come first; the subject, its crops and an earlier bundle's parts aren't offered.
    await within(dialog).findByRole("button", { name: "quay.jpg" })
    const choices = within(dialog).getByRole("list", {
      name: "Reference pictures",
    })
    expect(
      within(choices)
        .getAllByRole("button")
        .map((b) => b.textContent)
    ).toEqual(["Street view", "quay.jpg"])
    await user.click(
      within(choices).getByRole("button", { name: "Street view" })
    )

    const drag = (testId: string, to: number) => {
      const surface = within(dialog).getByTestId(testId)
      fireEvent.pointerDown(surface, { clientX: 20, clientY: 10, button: 0 })
      fireEvent.pointerMove(surface, { clientX: to, clientY: 50 })
      fireEvent.pointerUp(surface, { clientX: to, clientY: 50 })
    }
    drag("compare-subject", 100)
    drag("compare-reference", 160)
    await user.type(
      within(dialog).getByLabelText(/What matches/),
      "Same roofline"
    )
    await user.click(
      within(dialog).getByRole("button", { name: "Confirm location" })
    )
    await waitFor(() =>
      expect(be.sent.bundle).toEqual([
        {
          id: "K1",
          accuracy_m: 250,
          subject_box: [0.1, 0.1, 0.5, 0.5],
          reference_sha256: view,
          reference_box: [0.1, 0.1, 0.8, 0.5],
          note: "Same roofline",
        },
      ])
    )
    expect(
      await screen.findAllByText(
        /Without the side-by-side: no reference was picked/
      )
    ).not.toHaveLength(0)
    expect(
      await screen.findByText("Verification bundle saved")
    ).toBeInTheDocument()
  })
})

describe("Checking a location (UI-008, GEO-012)", () => {
  const VIEW = "a".repeat(64)
  const FAR = "b".repeat(64)
  const QUAY = "c".repeat(64)
  const CHECK = `${PAGE}/check`

  /** Two places, three clues, and what they can be compared with: two views and an upload. */
  function checkable(
    over: Partial<GeointState> = {},
    made: EvidenceOut[] = []
  ) {
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
      left: 0,
      top: 0,
      width: 200,
      height: 100,
    } as DOMRect)
    const be = backend({
      clues: [
        clue({ id: "C1", summary: "Banded lighthouse", origin: "ai" }),
        clue({
          id: "C2",
          summary: "Two cranes",
          bbox: [0.5, 0.4, 0.9, 0.8],
          status: "proposed",
        }),
        clue({ id: "C3", summary: "Palm trees", status: "rejected" }),
      ],
      candidates: [
        candidate({
          id: "K1",
          label: "South Quay",
          origin: "ai",
          rank: 1,
          score: 0.6,
          reasoning: "The pier bends the same way.",
          supports: ["C2", "C3"],
          contradicts: ["C1"],
        }),
        candidate({ id: "K2", label: "West Terminal", rank: 2 }),
      ],
      ...over,
    })
    const views = [
      [FAR, 3.5],
      [VIEW, 2.295],
    ] as const
    be.addStep(
      {
        tool: "geo_streetview",
        status: "succeeded",
        results_total: 2,
        results: views.map(([sha, lon]) => ({
          kind: "StreetView",
          payload: { evidence_sha256: sha, actual: { lon, lat: 48.8584 } },
        })),
        evidence: views.map(([sha256]) => ({ sha256, mime: "image/png" })),
      },
      { kind: "tool_result" }
    )
    be.addStep(
      {
        event: "challenge",
        candidate_id: "K1",
        assessment: "The port map draws the pier straight.",
        contradictions: [{ text: "Pier shape differs", severity: "weak" }],
      },
      { kind: "runtime" }
    )
    server.use(
      http.get(api("/cases/:id/evidence"), () =>
        HttpResponse.json({
          items: [
            makeEvidence(),
            makeEvidence({ sha256: QUAY, original_name: "quay.jpg" }),
            ...made,
          ],
          next_cursor: null,
        })
      )
    )
    return be
  }
  const drag = (testId: string, to: number) => {
    const surface = screen.getByTestId(testId)
    fireEvent.pointerDown(surface, { clientX: 20, clientY: 10, button: 0 })
    fireEvent.pointerMove(surface, { clientX: to, clientY: 50 })
    fireEvent.pointerUp(surface, { clientX: to, clientY: 50 })
  }
  const cards = async () =>
    within(
      await screen.findByRole("list", { name: "Clues of this place" })
    ).getAllByRole("listitem")

  it("opens from the shortlist on the best place, with the nearest view beside it", async () => {
    checkable()
    const user = userEvent.setup()
    const { router } = await renderApp(PAGE)
    await user.click(
      await screen.findByRole("link", { name: "Check side by side" })
    )
    expect(
      await screen.findByRole("heading", { name: "Is this South Quay?" })
    ).toBeInTheDocument()
    expect(router.state.location.pathname).toBe(CHECK)
    // Taken 37 m away, so it comes before the upload; the one 88 km away is last.
    const reference = await screen.findByRole("group", { name: "Reference" })
    expect(
      within(reference)
        .getAllByRole("button")
        .map((b) => [b.textContent, b.getAttribute("aria-pressed")])
    ).toEqual([
      ["Street view, 37 m away", "true"],
      ["quay.jpg", "false"],
      ["Street view, 88 km away", "false"],
    ])
    // The clue the operator rejected isn't asked about.
    expect(
      (await cards()).map(
        (c) => within(c).getAllByRole("button")[0].textContent
      )
    ).toEqual([
      "1. Street signFrom the agentBanded lighthouse",
      "2. Street signTwo cranes",
    ])
  })

  it("keeps the agent's reasoning, and which side a clue is on, closed until asked", async () => {
    checkable()
    const user = userEvent.setup()
    await renderApp(CHECK)
    const show = await screen.findByRole("button", {
      name: "Show the agent's reasoning",
    })
    expect(screen.getByText("The pier bends the same way.")).not.toBeVisible()
    expect(screen.getByText(/Clues against it/)).not.toBeVisible()
    await user.click(show)
    const reasoning = screen.getByRole("region", { name: "Reasoning" })
    expect(reasoning).toHaveTextContent("The pier bends the same way.")
    expect(reasoning).toHaveTextContent("Clues for it: 2. Clues against it: 1.")
    expect(reasoning).toHaveTextContent("Weak: Pier shape differs")
  })

  /** Confirm waits until the last mark is saved. */
  const confirmPlace = async (user: ReturnType<typeof userEvent.setup>) => {
    const button = screen.getByRole("button", { name: "Confirm South Quay" })
    await waitFor(() => expect(button).toBeEnabled())
    await user.click(button)
  }

  it("confirms once every clue is marked, by keyboard, and sends what was compared", async () => {
    const be = checkable()
    const user = userEvent.setup()
    await renderApp(CHECK)
    await screen.findByTestId("check-reference")
    expect(
      screen.getByRole("button", { name: "Confirm (2 left to judge)" })
    ).toBeDisabled()
    // Clue 1 is up: draw it in the reference, then mark it, which goes on to clue 2.
    drag("check-reference", 100)
    await user.keyboard("1")
    expect(screen.getByRole("status")).toHaveTextContent(
      "1 same, 0 different, 0 can't tell"
    )
    drag("check-reference", 160)
    // Typing a number in a field marks nothing.
    await user.type(screen.getByLabelText(/What convinces you/), "All 3 fit")
    expect(
      screen.getByRole("button", { name: "Confirm (1 left to judge)" })
    ).toBeDisabled()
    ;(document.activeElement as HTMLElement).blur()
    await user.keyboard("3")
    await confirmPlace(user)
    await waitFor(() =>
      expect(be.sent.bundle).toEqual([
        {
          id: "K1",
          accuracy_m: 250,
          subject_box: [0.1, 0.1, 0.9, 0.8],
          reference_sha256: VIEW,
          reference_box: [0.1, 0.1, 0.8, 0.5],
          note: "All 3 fit",
        },
      ])
    )
    // The marks went ahead of it, each with where the clue is in the reference.
    expect(be.sent.mark).toEqual([
      {
        clue: "C1",
        verdict: null,
        reference_sha256: VIEW,
        regions: { [VIEW]: [0.1, 0.1, 0.5, 0.5] },
      },
      {
        clue: "C1",
        verdict: "same",
        reference_sha256: VIEW,
        regions: { [VIEW]: [0.1, 0.1, 0.5, 0.5] },
      },
      {
        clue: "C2",
        verdict: null,
        reference_sha256: VIEW,
        regions: { [VIEW]: [0.1, 0.1, 0.8, 0.5] },
      },
      {
        clue: "C2",
        verdict: "cant_tell",
        reference_sha256: VIEW,
        regions: { [VIEW]: [0.1, 0.1, 0.8, 0.5] },
      },
    ])
    // Opened by its address, so there is nothing to go back to but the workspace.
    expect(
      await screen.findByRole("list", { name: "Candidates" })
    ).toBeInTheDocument()
  })

  it("takes a mark off again, and keeps the others when the screen is left", async () => {
    checkable()
    const user = userEvent.setup()
    const { router } = await renderApp(PAGE)
    await user.click(
      await screen.findByRole("link", { name: "Check side by side" })
    )
    const [first, second] = await cards()
    await user.click(within(first).getByRole("button", { name: "Different" }))
    await user.click(within(second).getByRole("button", { name: "Same" }))
    await user.click(within(second).getByRole("button", { name: "Same" }))
    expect(screen.getByRole("status")).toHaveTextContent(
      "0 same, 1 different, 0 can't tell"
    )
    await user.keyboard("{Escape}")
    await waitFor(() => expect(router.state.location.pathname).toBe(PAGE))
    await user.click(
      await screen.findByRole("link", { name: "Check side by side" })
    )
    expect(
      within((await cards())[0]).getByRole("button", { name: "Different" })
    ).toHaveAttribute("aria-pressed", "true")
  })

  const saved = (over: Partial<CheckMarkView>): CheckMarkView => ({
    candidate_id: "K1",
    clue_id: "C1",
    verdict: null,
    reference_sha256: null,
    regions: {},
    marked_at: null,
    updated_at: "2026-12-22T08:00:00Z",
    ...over,
  })

  it("goes on with a check that was left in another tab or before a reload", async () => {
    const be = checkable()
    be.marks.set(
      "K1/C1",
      saved({
        verdict: "different",
        reference_sha256: QUAY,
        regions: { [QUAY]: [0.2, 0.2, 0.6, 0.6] },
      })
    )
    const user = userEvent.setup()
    await renderApp(CHECK)
    // The picture it was compared with, not the nearest view; and the next clue is up.
    expect(await screen.findByTestId("check-reference")).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "quay.jpg" })).toHaveAttribute(
      "aria-pressed",
      "true"
    )
    const [first, second] = await cards()
    expect(
      within(first).getByRole("button", { name: "Different" })
    ).toHaveAttribute("aria-pressed", "true")
    expect(within(second).getAllByRole("button")[0]).toHaveAttribute(
      "aria-pressed",
      "true"
    )
    await user.keyboard("1")
    await confirmPlace(user)
    await waitFor(() =>
      expect(be.sent.bundle).toMatchObject([
        { reference_sha256: QUAY, reference_box: [0.2, 0.2, 0.6, 0.6] },
      ])
    )
    expect(be.sent.mark).toHaveLength(1)
  })

  it("says when a mark isn't saved, keeps it, and doesn't confirm without it", async () => {
    const be = checkable()
    let down = true
    server.use(
      http.put(api("/geoint/candidates/:id/marks/:clue"), () =>
        down
          ? HttpResponse.json(
              { detail: "The database is away" },
              { status: 503 }
            )
          : undefined
      )
    )
    const user = userEvent.setup()
    await renderApp(CHECK)
    await screen.findByTestId("check-reference")
    await user.keyboard("12")
    const alert = await screen.findByRole("alert")
    await waitFor(() =>
      expect(alert).toHaveTextContent(
        "Your marks on 2 clues aren't saved: The database is away"
      )
    )
    expect(screen.getByRole("status")).toHaveTextContent(
      "1 same, 1 different, 0 can't tell"
    )
    expect(
      screen.getByRole("button", { name: "Confirm South Quay" })
    ).toBeDisabled()
    down = false
    await user.click(within(alert).getByRole("button", { name: "Try again" }))
    await waitFor(() =>
      expect(screen.queryByRole("alert")).not.toBeInTheDocument()
    )
    expect([...be.marks.values()].map((m) => m.verdict)).toEqual([
      "same",
      "different",
    ])
    await confirmPlace(user)
    await waitFor(() => expect(be.sent.bundle).toHaveLength(1))
  })

  it("asks for nothing while the saved marks can't be read", async () => {
    const be = checkable()
    be.marks.set("K1/C1", saved({ verdict: "same" }))
    let down = true
    server.use(
      http.get(api("/geoint/candidates/:id/marks"), () =>
        down
          ? HttpResponse.json(
              { detail: "The database is away" },
              { status: 503 }
            )
          : undefined
      )
    )
    const user = userEvent.setup()
    await renderApp(CHECK)
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Your marks on this place couldn't be read: The database is away"
    )
    expect(
      screen.queryByRole("list", { name: "Clues of this place" })
    ).not.toBeInTheDocument()
    down = false
    await user.click(screen.getByRole("button", { name: "Try again" }))
    expect(
      await screen.findByRole("button", { name: "Confirm (1 left to judge)" })
    ).toBeInTheDocument()
  })

  it("leaves the keys to an open dialog, and compares with nothing when asked to", async () => {
    const be = checkable()
    const user = userEvent.setup()
    const { router } = await renderApp(`${CHECK}?candidate=K1`)
    await user.click(
      await screen.findByRole("button", { name: "All pictures (3)" })
    )
    await screen.findByRole("dialog")
    await user.keyboard("1{Escape}")
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument()
    )
    expect(router.state.location.pathname).toBe(CHECK)
    expect(
      screen.getByRole("button", { name: "Confirm (2 left to judge)" })
    ).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "All pictures (3)" }))
    await user.click(
      await screen.findByRole("button", { name: "None of these" })
    )
    expect(await screen.findByText(/No picture chosen/)).toBeInTheDocument()
    await user.keyboard("12")
    await confirmPlace(user)
    await waitFor(() =>
      expect(be.sent.bundle).toMatchObject([
        {
          reference_sha256: null,
          reference_box: null,
          note: "",
        },
      ])
    )
    expect([...be.marks.values()]).toMatchObject([
      { clue_id: "C1", verdict: "same", reference_sha256: null },
      { clue_id: "C2", verdict: "different", reference_sha256: null },
    ])
  })

  it("rules a place out with the marks as the reason, and goes on to the next", async () => {
    const be = checkable()
    const user = userEvent.setup()
    await renderApp(CHECK)
    await screen.findByTestId("check-reference")
    await user.keyboard("2")
    await user.click(screen.getByRole("button", { name: "Not this place" }))
    await user.click(await screen.findByRole("button", { name: "Rule it out" }))
    expect(
      await screen.findByRole("heading", { name: "Is this West Terminal?" })
    ).toBeInTheDocument()
    expect(be.sent.reject).toEqual([
      { id: "K1", reason: "Different: Banded lighthouse." },
    ])
    // It has no clues: nothing to judge, and the dialog confirms it as before.
    expect(screen.getByText(/no clues to judge/)).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Confirm location" }))
    const dialog = await screen.findByRole("dialog")
    expect(
      await within(dialog).findByRole("img", { name: /Reference: Street view/ })
    ).toBeInTheDocument()
  })

  it("takes a region typed as numbers", async () => {
    checkable()
    const user = userEvent.setup()
    await renderApp(CHECK)
    await screen.findByTestId("check-reference")
    await user.click(screen.getByText("Regions of clue 1 as numbers"))
    const fields = screen.getByRole("group", {
      name: "Clue 1 in the reference, in percent",
    })
    for (const [name, value] of [
      ["Left", "20"],
      ["Top", "30"],
      ["Right", "50"],
      ["Bottom", "60"],
    ])
      await user.type(within(fields).getByLabelText(name), value)
    expect(await screen.findByTestId("check-reference-region")).toHaveStyle({
      left: "20%",
      top: "30%",
      width: "30%",
      height: "30%",
    })
  })

  it("compares a video's clue on the frame it was read from", async () => {
    const frame = "f".repeat(64)
    const be = checkable(
      { investigation: investigation({ subject_kind: "video" }) },
      [makeEvidence({ sha256: frame, derived_from_sha256: SUBJECT })]
    )
    be.state.clues[0].frame_sha256 = frame
    const user = userEvent.setup()
    await renderApp(CHECK)
    expect(await screen.findByAltText("Your picture")).toHaveAttribute(
      "src",
      `/api/evidence/${frame}/content?case_id=${CASE}`
    )
    await user.keyboard("1")
    expect(screen.getByLabelText("Your video")).toBeInTheDocument()
    await user.keyboard("1")
    await confirmPlace(user)
    await waitFor(() =>
      expect(be.sent.bundle).toMatchObject([
        {
          // The one clue read on the frame has a box; the frame stands for the video.
          subject_frame_sha256: frame,
          subject_box: be.state.clues[0].bbox,
          reference_sha256: VIEW,
          reference_box: null,
        },
      ])
    )
  })

  it("takes only frames of a video that are still evidence", async () => {
    const [gone, there] = ["f".repeat(64), "e".repeat(64)]
    const be = checkable(
      { investigation: investigation({ subject_kind: "video" }) },
      [makeEvidence({ sha256: there, derived_from_sha256: SUBJECT })]
    )
    be.state.clues[0].frame_sha256 = gone
    for (const [sheet_sha256, at] of [
      [gone, 4],
      [there, 8],
    ])
      be.addStep(
        {
          tool: "media_watch",
          status: "succeeded",
          input: { media_sha256: SUBJECT, frames: 1 },
          results: [
            { payload: { media_sha256: SUBJECT, sheet_sha256, times_s: [at] } },
          ],
        },
        { kind: "tool_result" }
      )
    const user = userEvent.setup()
    await renderApp(CHECK)
    await screen.findByTestId("check-reference")

    // A place without clues is confirmed in the dialog, which lists the frames.
    await user.click(screen.getByRole("button", { name: "Not this place" }))
    await user.click(await screen.findByRole("button", { name: "Rule it out" }))
    await screen.findByRole("heading", { name: "Is this West Terminal?" })
    await user.click(screen.getByRole("button", { name: "Confirm location" }))
    const dialog = await screen.findByRole("dialog")
    const frames = await within(dialog).findByRole("list", {
      name: "Opened frames",
    })
    expect(
      within(frames)
        .getAllByRole("button")
        .map((b) => b.getAttribute("aria-label"))
    ).toEqual(["Frame at 0:08.0"])
  })

  it("confirms a video without a crop when its clue's frame is gone", async () => {
    const be = checkable({
      investigation: investigation({ subject_kind: "video" }),
    })
    be.state.clues[0].frame_sha256 = "f".repeat(64)
    const user = userEvent.setup()
    await renderApp(CHECK)
    await screen.findByTestId("check-reference")
    await user.keyboard("1")
    await user.keyboard("1")
    await confirmPlace(user)
    await waitFor(() => expect(be.sent.bundle).toHaveLength(1))
    expect(be.sent.bundle[0]).not.toHaveProperty("subject_frame_sha256")
    expect(be.sent.bundle[0]).toMatchObject({ subject_box: null })
  })

  it("has nothing to check once the location is confirmed", async () => {
    checkable({ investigation: investigation({ status: "confirmed" }) })
    await renderApp(CHECK)
    expect(
      await screen.findByText(
        "This investigation already has its confirmed location."
      )
    ).toBeInTheDocument()
    expect(
      screen.getByRole("link", { name: "Open the investigation" })
    ).toHaveAttribute("href", PAGE)
  })
})
