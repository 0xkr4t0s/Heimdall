import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type {
  CaseInvestigationView,
  GeointState,
  ProposalOut,
} from "@/api/gen/types.gen"
import { FakeEventSource } from "@/test/event-source"
import { api, makeCase, makeEvidence, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import {
  agentState,
  CASE_ID,
  caseInvestigation,
  INVESTIGATION_ID,
  person,
  pictureInvestigation,
  place,
  plan,
  planned,
  POST,
  proposals,
  runState,
  seat,
  session,
  shop,
  steps,
} from "./testing"

const PAGE = `/cases/${CASE_ID}/investigations/${INVESTIGATION_ID}`
const START = `/cases/${CASE_ID}/investigations`

beforeEach(() => {
  FakeEventSource.instances = []
  vi.stubGlobal("EventSource", FakeEventSource)
})

/** An API with this investigation, and what it was asked to do. */
function mockRun(
  state: GeointState = runState(),
  open: ProposalOut[] = proposals,
  kase = makeCase({ id: CASE_ID, llm_policy: "hosted" })
) {
  const asked: { route: string; body: unknown }[] = []
  let left = open
  const now = state
  const note = async (request: Request) => {
    const text = await request.text()
    asked.push({
      route: new URL(request.url).pathname.replace(/^\/api/, ""),
      body: text ? JSON.parse(text) : null,
    })
  }
  const base = "/geoint/investigations/:id"
  server.use(
    http.get(api("/cases/:id"), () => HttpResponse.json(kase)),
    http.get(api(base), () => HttpResponse.json(now)),
    http.get(api(`${base}/session`), () => HttpResponse.json(session)),
    http.get(api(`${base}/tools`), () =>
      HttpResponse.json({ tools: [], outside_tools: "ask", round: 3 })
    ),
    http.get(api(`${base}/steps`), () =>
      HttpResponse.json({ items: steps, next_cursor: null })
    ),
    http.get(api("/cases/:id/ai/proposals"), () =>
      HttpResponse.json({ items: left })
    ),
    http.post(api(`${base}/*`), async ({ request }) => {
      await note(request)
      return HttpResponse.json(now.investigation)
    }),
    http.patch(api(`${base}/session`), async ({ request }) => {
      await note(request)
      return HttpResponse.json(session)
    }),
    http.patch(api(base), async ({ request }) => {
      await note(request)
      return HttpResponse.json(now.investigation)
    }),
    http.post(api("/ai/proposals/:id/:how"), async ({ request, params }) => {
      await note(request)
      // A link brings along what it points at.
      left = left.filter((p) =>
        params.how === "accept" && params.id === seat.id
          ? false
          : p.id !== params.id
      )
      return HttpResponse.json({ id: "E1" })
    }),
    http.post(api("/geoint/candidates/:id/:how"), async ({ request }) => {
      await note(request)
      return HttpResponse.json(place)
    })
  )
  return asked
}

const waiting = (
  wait: Record<string, unknown>,
  over: Partial<CaseInvestigationView["agent"]> = {}
) =>
  runState({
    investigation: caseInvestigation({
      status: "waiting",
      agent: agentState({
        phase: "idle",
        calls: [],
        wait: { detail: "", since: "2026-10-03T09:08:00Z", tools: [], ...wait },
        ...over,
      } as never),
    }),
  })

const card = (name: string) => screen.findByRole("article", { name })

describe("the plan", () => {
  it("shows what each step would send, and approves it without a step", async () => {
    const asked = mockRun(runState({ investigation: planned() }), [])
    await renderApp(PAGE)
    const list = await screen.findByRole("list", { name: "Steps of the plan" })
    const [registry, , here, checks] = within(list)
      .getAllByRole("listitem")
      .filter((li) => li.querySelector("input"))
    expect(registry).toHaveTextContent(
      "Sends out: lanternfish.example, tide-shop.example and deep-shop.example"
    )
    expect(here).toHaveTextContent("Stays on this machine")
    expect(checks).toHaveTextContent("It leaves a trace with a service outside")
    expect(checks).toHaveTextContent("Name: Marek Sorel")
    // Nothing goes on until the plan is answered.
    expect(screen.queryByRole("button", { name: "Go on" })).toBeNull()
    expect(screen.getByRole("button", { name: /Send it back/ })).toBeDisabled()

    await userEvent.click(within(checks).getByRole("checkbox"))
    await userEvent.type(
      screen.getByLabelText(/Anything it should know/),
      "No names yet."
    )
    await userEvent.click(
      screen.getByRole("button", { name: "Approve 3 of 4 steps" })
    )
    await waitFor(() => expect(asked).toHaveLength(1))
    expect(asked[0]).toEqual({
      route: `/geoint/investigations/${INVESTIGATION_ID}/plan/approve`,
      body: { plan: plan.id, leave_out: [4], note: "No names yet." },
    })
  })

  it("shows characters in it that would not show by themselves", async () => {
    const inv = planned()
    const waits = inv.agent.proposed_plan!
    waits.steps = [{ ...waits.steps[0], targets: ["tide\u200b.example"] }]
    mockRun(runState({ investigation: inv }), [])
    await renderApp(PAGE)
    expect(
      await screen.findByText("Sends out: tide\\u{200b}.example")
    ).toBeInTheDocument()
  })

  it("is sent back with a note", async () => {
    const asked = mockRun(runState({ investigation: planned() }), [])
    await renderApp(PAGE)
    await userEvent.type(
      await screen.findByLabelText(/Anything it should know/),
      "Start with the post."
    )
    await userEvent.click(screen.getByRole("button", { name: /Send it back/ }))
    await waitFor(() => expect(asked).toHaveLength(1))
    expect(asked[0].route).toMatch(/plan\/send-back$/)
    expect(asked[0].body).toEqual({
      plan: plan.id,
      note: "Start with the post.",
    })
  })

  it("can't be approved with every step left out", async () => {
    mockRun(runState({ investigation: planned() }), [])
    await renderApp(PAGE)
    for (const box of await screen.findAllByRole("checkbox"))
      await userEvent.click(box)
    expect(screen.getByRole("button", { name: /^Approve/ })).toBeDisabled()
    expect(screen.getByText(/A plan needs a step/)).toBeInTheDocument()
  })
})

describe("what it finds", () => {
  it("shows each finding with its words, and the lookups in one line", async () => {
    mockRun()
    await renderApp(PAGE)
    expect(await card("Marek Sorel")).toHaveTextContent(
      "“Marek Sorel sells through the Tide Shop”"
    )
    expect(await screen.findByText("4 to decide on")).toBeInTheDocument()
    const folded = screen.getByText(/^3 lookups on .*, 1 failed$/)
    expect(folded.closest("details")).not.toHaveAttribute("open")

    await userEvent.click(screen.getByRole("button", { name: "Findings only" }))
    expect(screen.queryByText(/^3 lookups on/)).toBeNull()
    expect(await card("Tide Shop")).toBeInTheDocument()
  })

  it("leaves out what another run proposed", async () => {
    mockRun(runState(), [
      person,
      { ...shop, id: "X.other", run_id: "X", caption: "Somebody else's" },
    ])
    await renderApp(PAGE)
    await card("Marek Sorel")
    expect(screen.queryByText("Somebody else's")).toBeNull()
  })

  it("accepts a link with what it points at, and goes on showing them", async () => {
    const asked = mockRun()
    await renderApp(PAGE)
    const link = await card("Marek Sorel, Tide Shop")
    expect(link).toHaveTextContent(
      "Accepting it also accepts Marek Sorel, Tide Shop."
    )
    await userEvent.click(within(link).getByRole("button", { name: /^Accept/ }))
    await screen.findByText("1 to decide on")
    expect(asked[0].route).toBe(`/ai/proposals/${seat.id}/accept`)
    for (const name of ["Marek Sorel", "Tide Shop", "Marek Sorel, Tide Shop"]) {
      const done = await card(name)
      expect(done).toHaveTextContent("Checked by you")
      expect(within(done).queryByRole("button")).toBeNull()
    }
  })

  it("rejects one and keeps the others open", async () => {
    const asked = mockRun()
    await renderApp(PAGE)
    await userEvent.click(
      await screen.findByRole("button", { name: "Reject Tide Shop" })
    )
    await screen.findByText("3 to decide on")
    expect(asked[0].route).toBe(`/ai/proposals/${shop.id}/reject`)
    expect(await card("Tide Shop")).toHaveTextContent("Ruled out")
  })

  it("opens one again when its run says more of the same thing", async () => {
    mockRun()
    await renderApp(PAGE)
    await userEvent.click(
      await screen.findByRole("button", { name: "Reject Tide Shop" })
    )
    await screen.findByText("3 to decide on")
    const more = {
      ...shop,
      statements: [{ ...shop.statements[0], id: 999, value: "Tide Shop Ltd" }],
    }
    server.use(
      http.get(api("/cases/:id/ai/proposals"), () =>
        HttpResponse.json({ items: [person, more, seat] })
      )
    )
    await userEvent.click(
      screen.getByRole("button", { name: "Reject Marek Sorel" })
    )
    await waitFor(async () =>
      expect(await card("Tide Shop")).toHaveTextContent("Tide Shop Ltd")
    )
    expect(
      screen.getByRole("button", { name: "Accept Tide Shop" })
    ).toBeEnabled()
  })

  it("opens the evidence a finding quotes over the page", async () => {
    mockRun()
    const { router } = await renderApp(PAGE)
    const found = await card("Marek Sorel")
    await userEvent.click(within(found).getByRole("link", { name: /^c4c4/ }))
    expect(await screen.findByRole("dialog")).toBeInTheDocument()
    expect(router.state.location.pathname).toBe(PAGE)
  })

  it("confirms a place here, after saying what that does", async () => {
    const asked = mockRun()
    await renderApp(PAGE)
    await userEvent.click(
      await screen.findByRole("button", { name: "Confirm Port Verra market" })
    )
    const dialog = await screen.findByRole("dialog")
    expect(dialog).toHaveTextContent("pick up at the market in Port Verra")
    expect(dialog).toHaveTextContent("this ends it")
    const accuracy = within(dialog).getByLabelText("Accuracy in metres")
    await userEvent.clear(accuracy)
    await userEvent.type(accuracy, "250")
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Confirm the place" })
    )
    await waitFor(() => expect(asked).toHaveLength(1))
    expect(asked[0].route).toBe(`/geoint/candidates/${place.id}/confirm`)
    expect(asked[0].body).toMatchObject({ accuracy_m: 250 })
  })

  it("doesn't call it nothing when its proposals can't be read", async () => {
    mockRun()
    server.use(
      http.get(api("/cases/:id/ai/proposals"), () =>
        HttpResponse.json({ detail: "database is away" }, { status: 500 })
      )
    )
    await renderApp(PAGE)
    expect(
      await screen.findByText(/Couldn't load what it proposed/)
    ).toBeInTheDocument()
  })
})

describe("steering it", () => {
  it("says what left the machine", async () => {
    mockRun()
    await renderApp(PAGE)
    const left = await screen.findByRole("region", {
      name: "What left this machine",
    })
    await waitFor(() => expect(left).toHaveTextContent("3 answers, $1.84"))
    expect(left).toHaveTextContent("3 calls")
    expect(left).toHaveTextContent("tide-shop.example")
    expect(left).toHaveTextContent("No file of the case went to these tools.")
  })

  it("pauses, stops and takes a note while it runs", async () => {
    const asked = mockRun()
    await renderApp(PAGE)
    await userEvent.click(await screen.findByRole("button", { name: "Pause" }))
    await userEvent.click(
      screen.getByRole("button", { name: "Stop and keep findings" })
    )
    await userEvent.type(
      screen.getByLabelText(/reads this before its next step/),
      "Leave out deep-shop.{Enter}"
    )
    await waitFor(() => expect(asked).toHaveLength(3))
    expect(asked.map((a) => a.route.split("/").at(-1))).toEqual([
      "pause",
      "cancel",
      "feedback",
    ])
    expect(asked[2].body).toEqual({ text: "Leave out deep-shop." })
  })

  it("turns a change of plan into such a note", async () => {
    const asked = mockRun()
    await renderApp(PAGE)
    await userEvent.click(
      await screen.findByRole("button", { name: "Change the plan" })
    )
    await userEvent.keyboard("read the post first.{Enter}")
    await waitFor(() => expect(asked).toHaveLength(1))
    expect(asked[0].body).toEqual({
      text: "Propose a new plan: read the post first.",
    })
  })

  it("goes on with a note once it has finished", async () => {
    const asked = mockRun(waiting({ reason: "done" }))
    await renderApp(PAGE)
    await userEvent.type(
      await screen.findByLabelText(/reads this once it goes on/),
      "Now the third shop."
    )
    await userEvent.click(
      screen.getByRole("button", { name: "Send and go on" })
    )
    await waitFor(() => expect(asked).toHaveLength(2))
    expect(asked.map((a) => a.route.split("/").at(-1))).toEqual([
      "feedback",
      "resume",
    ])
  })

  it("offers to raise the budget that ran out", async () => {
    const asked = mockRun(waiting({ reason: "budget.usd" }))
    await renderApp(PAGE)
    await userEvent.click(
      await screen.findByRole("button", { name: /budget$/i })
    )
    const dialog = await screen.findByRole("dialog")
    const dollars = within(dialog).getByRole("textbox", { name: /^Dollars/ })
    await userEvent.clear(dollars)
    await userEvent.type(dollars, "8")
    await userEvent.type(dollars, "{Enter}")
    await waitFor(() => expect(asked[0]?.body).toMatchObject({ max_usd: 8 }))
  })

  it("starts nothing in a case without a hosted model", async () => {
    mockRun(
      waiting({ reason: "done" }),
      [],
      makeCase({ id: CASE_ID, llm_policy: "local_only" })
    )
    await renderApp(PAGE)
    expect(
      await screen.findByText(/doesn't allow a hosted model/)
    ).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Go on" })).toBeDisabled()
  })

  it("sends a geolocation to its own workspace", async () => {
    mockRun(runState({ investigation: pictureInvestigation() }))
    await renderApp(PAGE)
    expect(
      await screen.findByRole("link", { name: /Geolocate workspace/ })
    ).toHaveAttribute("href", `/cases/${CASE_ID}/geolocate/${INVESTIGATION_ID}`)
  })
})

describe("starting one", () => {
  function mockStart(run: () => Response = () => HttpResponse.json(planned())) {
    const asked = mockRun(runState({ investigation: planned() }), [])
    const made: unknown[] = []
    const list: CaseInvestigationView[] = []
    server.use(
      http.get(api("/cases/:id/evidence"), () =>
        HttpResponse.json({
          items: [
            makeEvidence({
              sha256: POST,
              original_name: "post.txt",
              mime: "text/plain",
            }),
            makeEvidence({
              sha256: "ab".repeat(32),
              original_name: "harbor.webp",
              mime: "image/webp",
            }),
          ],
          next_cursor: null,
        })
      ),
      http.get(api("/cases/:id/investigations"), () =>
        HttpResponse.json({ items: list })
      ),
      http.post(api("/cases/:id/investigations"), async ({ request }) => {
        made.push(await request.json())
        return HttpResponse.json(caseInvestigation({ status: "open" }), {
          status: 201,
        })
      }),
      http.post(api("/geoint/investigations/:id/run"), () => {
        asked.push({ route: "run", body: null })
        return run()
      })
    )
    return { asked, made, list }
  }

  it("takes the goal from the address and starts once asked to", async () => {
    const { asked, made } = mockStart()
    const { router } = await renderApp(
      `${START}?goal=${encodeURIComponent("Who runs it?")}`
    )
    const goal = await screen.findByLabelText("What should it find out?")
    expect(goal).toHaveValue("Who runs it?")
    expect(made).toEqual([])
    await userEvent.click(screen.getByRole("button", { name: "Start" }))
    await screen.findByText("Approve its plan?")
    expect(made).toEqual([{ goal: "Who runs it?" }])
    expect(asked[0].route).toBe("run")
    expect(router.state.location.pathname).toBe(PAGE)
  })

  it("starts from a text of the case alone", async () => {
    const { made } = mockStart()
    await renderApp(`${START}?sha=${POST}`)
    const text = await screen.findByLabelText("Start from a text of the case")
    await waitFor(() => expect(text).toHaveDisplayValue("post.txt"))
    expect(within(text).queryByText("harbor.webp")).toBeNull()
    await userEvent.click(screen.getByRole("button", { name: "Start" }))
    await waitFor(() =>
      expect(made).toEqual([{ goal: "", subject_sha256: POST }])
    )
  })

  it("opens the investigation also when its agent can't start", async () => {
    mockStart(() =>
      HttpResponse.json({ detail: "no hosted model is set" }, { status: 409 })
    )
    const { router } = await renderApp(`${START}?goal=Why`)
    await userEvent.click(await screen.findByRole("button", { name: "Start" }))
    expect(
      await screen.findByText(/It was opened but didn't start/)
    ).toBeInTheDocument()
    await waitFor(() => expect(router.state.location.pathname).toBe(PAGE))
  })

  it("lists the case's investigations with what they wait for", async () => {
    const { list } = mockStart()
    list.push(planned(), caseInvestigation({ id: "I2", title: "The boat" }))
    await renderApp(START)
    const rows = await screen.findByRole("region", { name: "Investigations" })
    expect(
      within(rows).getByRole("link", { name: /Read its plan/ })
    ).toHaveAttribute("href", PAGE)
    expect(
      within(rows).getByRole("link", { name: /The boat/ })
    ).toBeInTheDocument()
  })

  it("says why it can't be started when AI is off", async () => {
    mockStart()
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ id: CASE_ID, llm_policy: "disabled" }))
      )
    )
    await renderApp(`${START}?goal=Why`)
    expect(await screen.findByText(/AI is off for this case/)).toBeVisible()
    expect(screen.getByRole("button", { name: "Start" })).toBeDisabled()
  })
})
