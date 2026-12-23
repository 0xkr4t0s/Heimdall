import { act, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { afterEach, describe, expect, it, vi } from "vitest"

import type { AlertOut, GeointState, InboxOut } from "@/api/gen/types.gen"
import { writePreference } from "@/lib/preferences"
import { api, makeCase, makeInbox, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import {
  finishedJob,
  runningJob,
  waitingAlerts,
  waitingInvestigation,
  waitingMerge,
  waitingProposals,
  waitingRecipe,
  waitingRun,
} from "./testing"

const list = () => screen.findByRole("listbox", { name: "Waiting for you" })
const options = async () =>
  within(await list())
    .getAllByRole("option")
    .map((o) => o.querySelector(".font-semibold")!.textContent)
const chosen = () => screen.getByRole("option", { selected: true })
const detail = () => screen.getByRole("complementary", { name: "Chosen item" })
/** Y and N wait until the operator can have read the question. */
const readIt = () => act(() => new Promise((r) => setTimeout(r, 750)))

function geoint(over: object = {}): GeointState {
  const clue = { id: "C1", status: "accepted", confidence: 1 }
  const place = {
    investigation_id: "I1",
    geom: { type: "Point", coordinates: [16.8, 42.3] },
    status: "proposed",
    created_at: "2026-10-02T15:00:00Z",
  }
  return {
    investigation: {
      id: "I1",
      case_id: makeCase().id,
      subject_sha256: "a".repeat(64),
      subject_kind: "image",
      title: "harbor.webp",
      status: "waiting",
      mode: "autopilot",
      budget: { max_rounds: 8, max_tool_calls: 30, max_input_tokens: 400000 },
      used: { rounds: 8, tool_calls: 3, input_tokens: 1000, output_tokens: 10 },
      skills: [],
      created_at: "2026-10-02T15:00:00Z",
      updated_at: "2026-10-02T16:00:00Z",
      agent: { phase: "idle", round: 8 },
      ...over,
    },
    clues: [clue],
    candidates: [
      { ...place, id: "K2", label: "West Terminal", rank: 2, score: 0.4 },
      { ...place, id: "K1", label: "South Quay", rank: 1, score: 0.6 },
      { ...place, id: "K3", label: "Cape", rank: null, status: "rejected" },
    ],
    steps: [],
    steps_total: 0,
    solver: null,
  } as unknown as GeointState
}

/** The inbox and what its items' details read. `state.inbox` can change between reads. */
function backend(inbox: Partial<InboxOut>, state = geoint()) {
  const world = { inbox: makeInbox(inbox), calls: [] as string[], reads: 0 }
  const drop = (id: string) => {
    const waiting = world.inbox.waiting.filter((w) => w.id !== id)
    world.inbox = { ...world.inbox, waiting, waiting_total: waiting.length }
  }
  const answers = (path: string, id: string, body: object = {}) =>
    http.post(api(path), () => {
      world.calls.push(path)
      drop(id)
      return HttpResponse.json(body)
    })
  server.use(
    http.get(api("/inbox"), () => {
      world.reads += 1
      return HttpResponse.json(world.inbox)
    }),
    http.get(api("/jobs/:id"), () =>
      HttpResponse.json(
        makeJob({
          id: "J1",
          runs: [
            {
              ...makeJob().runs[0],
              id: "R1",
              status: "needs_human",
              queue: "browser",
            },
          ],
        })
      )
    ),
    http.get(api("/geoint/investigations/:id"), () => HttpResponse.json(state)),
    http.get(api("/geoint/investigations/:id/tools"), () =>
      HttpResponse.json({
        tools: [
          {
            tool: "web_search",
            title: "Web search",
            approval: "needed",
            input_schema: {},
          },
        ],
      })
    ),
    answers("/runs/R1/resume", "run:R1"),
    answers("/jobs/J1/cancel", "run:R1"),
    answers(
      "/geoint/investigations/I1/outside-tools/allow",
      "investigation:I1"
    ),
    answers("/geoint/investigations/I1/resume", "investigation:I1"),
    answers(
      `/cases/${makeCase().id}/merge-suggestions/M1/accept`,
      "merge:M1",
      {}
    ),
    answers(
      `/cases/${makeCase().id}/merge-suggestions/M1/reject`,
      "merge:M1",
      {}
    )
  )
  return world
}

describe("Waiting for you (UI-007)", () => {
  it("lists what waits across cases, with the chosen item's detail beside it", async () => {
    backend({ waiting: [waitingInvestigation(), waitingProposals()] })
    await renderApp("/")
    expect(await options()).toEqual([
      "Check where harbor.webp was taken",
      "Review 3 proposals from capture.txt",
    ])
    expect(screen.getByText("2 things in 2 cases")).toBeInTheDocument()
    expect(chosen()).toHaveTextContent("17 h")
    expect(
      within(detail()).getByRole("heading", {
        name: "2 places fit, led by South Quay.",
      })
    ).toBeInTheDocument()
    // Only the places still open, the best first, and the score at its value: 0.6 of 2.
    const places = await screen.findByRole("list", { name: "Places that fit" })
    expect(
      within(places)
        .getAllByRole("listitem")
        .map((li) => li.textContent)
    ).toEqual(["South Quayscore 0.60", "West Terminalscore 0.40"])
    expect(places.querySelector("[style]")).toHaveStyle({ width: "30%" })
    expect(
      within(detail()).getByRole("link", { name: /Check it/ })
    ).toHaveAttribute("href", `/cases/${makeCase().id}/geolocate/I1/check`)
  })

  it("sends a case investigation and what it proposed to its own screen (AI-009)", async () => {
    const goal = "Who runs the shop, and since when?"
    const title = "Who runs the shop?"
    const proposed = waitingProposals({ investigation_id: "I1" })
    backend({
      waiting: [
        waitingInvestigation({ reason: "plan", goal, title, subject: null }),
        proposed,
      ],
    })
    await renderApp("/")
    expect((await options())[0]).toBe("Read its plan: Who runs the shop?")
    const page = `/cases/${makeCase().id}/investigations/I1`
    expect(
      within(detail()).getByRole("link", { name: /Read the plan/ })
    ).toHaveAttribute("href", page)
    // Its agent waits for the plan and not for the operator to let it go on.
    expect(within(detail()).queryByRole("button", { name: /Go on/ })).toBeNull()
    await userEvent.keyboard("{ArrowDown}")
    expect(
      within(detail()).getByRole("link", { name: /Review them/ })
    ).toHaveAttribute("href", `/cases/${proposed.case.id}/investigations/I1`)
  })

  it("is worked by keyboard: arrows choose, Enter opens", async () => {
    backend({ waiting: [waitingRun(), waitingProposals()] })
    const { router } = await renderApp("/")
    await list()
    const user = userEvent.setup()
    await user.keyboard("{ArrowDown}")
    expect(chosen()).toHaveTextContent("Review 3 proposals")
    expect(chosen()).toHaveFocus()
    expect(router.state.location.search).toEqual({ item: "proposals:R2" })
    // The end of the list is the end.
    await user.keyboard("{ArrowDown}")
    expect(chosen()).toHaveTextContent("Review 3 proposals")
    await user.keyboard("{Home}{End}{Enter}")
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(
        "/cases/01K6CASE000000000000000002/proposals"
      )
    )
    // Back returns to the item, not to the top.
    act(() => router.history.back())
    await list()
    expect(chosen()).toHaveTextContent("Review 3 proposals")
  })

  it("leaves keys alone that belong to a control or an open dialog", async () => {
    backend({ waiting: [waitingRun(), waitingProposals()] })
    await renderApp("/")
    await list()
    const user = userEvent.setup()
    screen.getByRole("switch").focus()
    await user.keyboard("{ArrowDown}h")
    expect(chosen()).toHaveTextContent("Demo echo needs a person")
    expect(screen.queryByText("Later", { selector: "span" })).toBeNull()

    act(() => (document.activeElement as HTMLElement).blur())
    await user.keyboard("{Control>}k{/Control}")
    await screen.findByRole("dialog", { name: "Command palette" })
    act(() => (document.activeElement as HTMLElement).blur())
    await user.keyboard("h")
    // The dialog hides the list from assistive technology, so look past that.
    expect(
      screen.getByRole("option", {
        name: /Demo echo needs a person/,
        selected: true,
        hidden: true,
      })
    ).not.toHaveTextContent("Later")
  })

  it("puts an item off until the next visit, and takes that back", async () => {
    backend({ waiting: [waitingRun(), waitingMerge()] })
    const first = await renderApp("/")
    await list()
    const user = userEvent.setup()
    await user.keyboard("h")
    expect(await options()).toEqual([
      "Decide: are M. Sorel and Marc Sorel the same?",
      "Demo echo needs a person",
    ])
    expect(chosen()).toHaveTextContent("M. Sorel")
    // It still waits, so it still counts.
    expect(screen.getByTestId("waiting-count")).toHaveTextContent("2")

    // The same visit after a reload.
    first.unmount()
    const second = await renderApp("/")
    await list()
    expect((await options())[1]).toBe("Demo echo needs a person")
    await user.click(screen.getByText("Demo echo needs a person"))
    await user.click(
      within(detail()).getByRole("button", { name: /Not later/ })
    )
    expect((await options())[0]).toBe("Demo echo needs a person")

    // The next visit.
    await user.keyboard("{Tab}")
    await user.click(within(detail()).getByRole("button", { name: /Later/ }))
    expect((await options())[1]).toBe("Demo echo needs a person")
    second.unmount()
    writePreference("inbox:seen", String(Date.now() - 2 * 3_600_000))
    await renderApp("/")
    await list()
    expect((await options())[0]).toBe("Demo echo needs a person")
  })

  it("keeps the open item open when something else arrives above it", async () => {
    const world = backend({ waiting: [waitingMerge()] })
    const { queryClient } = await renderApp("/")
    await list()
    world.inbox = makeInbox({ waiting: [waitingRun(), waitingMerge()] })
    await act(() => queryClient.invalidateQueries())
    await waitFor(async () => expect(await options()).toHaveLength(2))
    expect(chosen()).toHaveTextContent("M. Sorel")
  })
})

describe("answering from the list (UI-007)", () => {
  it("shows what alerts say and marks them all as seen (CORE-009)", async () => {
    const sha = "c".repeat(64)
    const alert: AlertOut = {
      id: "AL1",
      ts: "2026-10-03T08:55:00Z",
      kind: "integrity",
      severity: "critical",
      title: "Integrity check failed for 1 file",
      payload: {
        files: [
          {
            sha256: sha,
            detail: "blob file is missing",
            cases: [{ id: "C9", title: "Harbour" }],
          },
        ],
      },
      monitor_id: null,
      case_id: null,
      case_title: null,
      times: 1,
      seen_at: null,
      pushed_at: null,
      push_error: null,
      rule_start_id: null,
    }
    const damage = waitingAlerts({
      case: null,
      monitor_id: null,
      alert_kind: "integrity",
      title: alert.title,
      severity: "critical",
      alert_ids: ["AL1"],
      alerts: 1,
    })
    const world = backend({ waiting: [damage] })
    let body: unknown
    server.use(
      http.get(api("/alerts"), () =>
        HttpResponse.json({
          items: [{ ...alert, id: "other", payload: {} }, alert],
          next_cursor: null,
          unseen_total: 2,
        })
      ),
      http.post(api("/alerts/seen"), async ({ request }) => {
        body = await request.json()
        world.inbox = makeInbox()
        return HttpResponse.json({ seen: 1, unseen_total: 1 })
      })
    )
    await renderApp("/")
    expect(await options()).toEqual([alert.title])
    expect(chosen()).toHaveTextContent("Across cases")
    expect(
      await within(detail()).findByRole("link", { name: "Harbour" })
    ).toHaveAttribute("href", `/cases/C9/evidence?sha=${sha}`)
    expect(
      within(detail()).getByRole("link", { name: /Open Monitors/ })
    ).toHaveAttribute("href", "/monitors")
    await readIt()
    await userEvent.setup().keyboard("y")
    expect(
      await screen.findByText("Nothing is waiting for you")
    ).toBeInTheDocument()
    expect(body).toEqual({ ids: ["AL1"] })
  })

  it("opens the live browser of a run, and says when it gives up", async () => {
    backend({ waiting: [waitingRun()] })
    await renderApp("/")
    await list()
    expect(
      await within(detail()).findByRole("link", { name: /Open the browser/ })
    ).toHaveAttribute("href", `/cases/${makeCase().id}/jobs/J1/handoff/R1`)
    expect(
      within(detail()).getByText("It gives up in 2 minutes.")
    ).toBeInTheDocument()
  })

  it("opens the job of a recipe that asks to choose images", async () => {
    backend({ waiting: [waitingRecipe()], waiting_total: 1 })
    const user = userEvent.setup()
    const { router } = await renderApp("/")
    expect(await options()).toEqual([
      "Choose from 12 images for https://video.example/1",
    ])
    expect(detail()).toHaveTextContent("New video: Pick the frames to search.")
    await user.keyboard("{Enter}")
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(
        `/cases/${makeCase().id}/jobs/J5`
      )
    )
  })

  it("resumes a run that has no browser", async () => {
    const world = backend({ waiting: [waitingRun()] })
    const job = makeJob({ id: "J1" })
    server.use(
      http.get(api("/jobs/:id"), () =>
        HttpResponse.json({
          ...job,
          runs: [{ ...job.runs[0], id: "R1", status: "needs_human" }],
        })
      )
    )
    await renderApp("/")
    await list()
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /Resume/ })).toBeEnabled()
    )
    await userEvent.setup().keyboard("{Enter}")
    expect(
      await screen.findByText("Nothing is waiting for you")
    ).toBeInTheDocument()
    expect(world.calls).toEqual(["/runs/R1/resume"])
  })

  it("keeps a resumed run answered until the run itself goes on", async () => {
    const world = backend({ waiting: [waitingRun()] })
    const job = makeJob({ id: "J1" })
    let resumes = 0
    server.use(
      http.get(api("/jobs/:id"), () =>
        HttpResponse.json({
          ...job,
          runs: [{ ...job.runs[0], id: "R1", status: "needs_human" }],
        })
      ),
      // The API only passes the resume on; the worker sees it a moment later.
      http.post(api("/runs/R1/resume"), () => {
        resumes += 1
        setTimeout(() => {
          world.inbox = { ...world.inbox, waiting: [], waiting_total: 0 }
        }, 600)
        return HttpResponse.json({}, { status: 202 })
      })
    )
    await renderApp("/")
    await list()
    const resume = () => screen.getByRole("button", { name: /Resume/ })
    await waitFor(() => expect(resume()).toBeEnabled())
    const user = userEvent.setup()
    await user.keyboard("{Enter}")
    await waitFor(() => expect(resumes).toBe(1))
    const reads = world.reads
    await waitFor(() => expect(world.reads).toBeGreaterThan(reads))
    expect(resume()).toBeDisabled()
    await user.keyboard("{Enter}")
    expect(
      await screen.findByText(
        "Nothing is waiting for you",
        {},
        { timeout: 3000 }
      )
    ).toBeInTheDocument()
    expect(resumes).toBe(1)
  })

  const held = geoint({
    agent: {
      phase: "tools",
      round: 2,
      outside_tools: "ask",
      calls: [
        {
          id: "2.1",
          round: 2,
          tool: "web_search",
          input: { query: "red lighthouse" },
          reason: "Find the light.",
          outside: true,
          state: "held",
        },
      ],
    },
  })
  const asks = waitingInvestigation({
    reason: "outside_tools",
    tools: ["web_search"],
    held_calls: 1,
  })

  it("shows what would leave, and Y allows it only once it can have been read", async () => {
    const world = backend({ waiting: [asks, waitingMerge()] }, held)
    await renderApp("/")
    await list()
    const calls = await screen.findByRole("list", { name: "Waiting calls" })
    expect(calls).toHaveTextContent("Web search")
    expect(calls).toHaveTextContent("query: red lighthouse")
    const user = userEvent.setup()
    await readIt()
    // The second press comes too soon for the question that takes its place.
    await user.keyboard("y")
    await waitFor(() => expect(chosen()).toHaveTextContent("M. Sorel"))
    await user.keyboard("y")
    expect(world.calls).toEqual([
      "/geoint/investigations/I1/outside-tools/allow",
    ])
    expect(screen.getByTestId("waiting-count")).toHaveTextContent("1")
  })

  it("goes on without outside tools with N", async () => {
    const world = backend({ waiting: [asks] }, held)
    await renderApp("/")
    await screen.findByRole("list", { name: "Waiting calls" })
    await readIt()
    await userEvent.setup().keyboard("n")
    await screen.findByText("Nothing is waiting for you")
    expect(world.calls).toEqual(["/geoint/investigations/I1/resume"])
  })

  it("raises a budget in place", async () => {
    const world = backend({
      waiting: [waitingInvestigation({ reason: "budget.rounds" })],
    })
    let sent: unknown
    server.use(
      http.patch(api("/geoint/investigations/:id"), async ({ request }) => {
        sent = await request.json()
        return HttpResponse.json(geoint().investigation)
      })
    )
    await renderApp("/")
    await list()
    const user = userEvent.setup()
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: /Raise the budget/ })
      ).toBeEnabled()
    )
    await user.keyboard("{Enter}")
    const dialog = await screen.findByRole("dialog")
    const rounds = within(dialog).getByLabelText(/Rounds/)
    await user.clear(rounds)
    await user.type(rounds, "16")
    await user.click(
      within(dialog).getByRole("button", { name: "Save and continue" })
    )
    await screen.findByText("Nothing is waiting for you")
    expect(sent).toMatchObject({ budget: { max_rounds: 16 } })
    expect(world.calls).toEqual(["/geoint/investigations/I1/resume"])
  })

  it("offers no budget to raise when a conversation's own ran out", async () => {
    backend({ waiting: [waitingInvestigation({ reason: "budget.usd" })] })
    await renderApp("/")
    await list()
    expect(
      await within(detail()).findByRole("link", {
        name: /Open the investigation/,
      })
    ).toHaveAttribute("href", `/cases/${makeCase().id}/geolocate/I1`)
    expect(
      screen.queryByRole("button", { name: /Raise the budget/ })
    ).not.toBeInTheDocument()
  })

  it("merges or keeps apart, and shows the reason when that fails", async () => {
    const world = backend({ waiting: [waitingMerge()] })
    server.use(
      http.post(
        api("/cases/:id/merge-suggestions/:s/reject"),
        () =>
          HttpResponse.json(
            { status: 409, detail: "already decided" },
            { status: 409 }
          ),
        { once: true }
      )
    )
    await renderApp("/")
    await list()
    const user = userEvent.setup()
    await user.click(screen.getByRole("button", { name: /Keep apart/ }))
    expect(await screen.findByText("already decided")).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: /Merge/ }))
    await screen.findByText("Nothing is waiting for you")
    expect(world.calls).toEqual([
      `/cases/${makeCase().id}/merge-suggestions/M1/accept`,
    ])
  })
})

describe("what runs and what ended (UI-007)", () => {
  it("says what is running when nothing waits", async () => {
    backend({ running: [runningJob()], finished: [finishedJob()] })
    await renderApp("/")
    expect(
      await screen.findByText(/1 thing is running, listed below/)
    ).toBeInTheDocument()
    const running = screen.getByRole("region", { name: "Working now" })
    expect(running).toHaveTextContent("Reverse image search: port.example")
    expect(running).toHaveTextContent("2 of 5 done")
    expect(
      screen.getByRole("region", { name: "Finished in the last day" })
    ).toHaveTextContent("4 results")
  })

  it("lists an investigation the operator paused apart, without counting it", async () => {
    backend({ waiting: [waitingInvestigation({ reason: "paused" })] })
    await renderApp("/")
    expect(
      await screen.findByRole("region", { name: "Paused by you" })
    ).toHaveTextContent("Where was harbor.webp taken?")
    expect(screen.getByText("Nothing is waiting for you")).toBeInTheDocument()
    expect(screen.queryByTestId("waiting-count")).toBeNull()
  })

  it("asks for what ended since the last visit", async () => {
    const left = new Date(Date.now() - 5 * 3_600_000)
    writePreference("inbox:seen", String(left.getTime()))
    let since: string | null = null
    server.use(
      http.get(api("/inbox"), ({ request }) => {
        since = new URL(request.url).searchParams.get("since")
        return HttpResponse.json(makeInbox({ finished: [finishedJob()] }))
      })
    )
    await renderApp("/")
    expect(
      await screen.findByRole("region", {
        name: "Finished since your last visit",
      })
    ).toBeInTheDocument()
    expect(since).toBe(left.toISOString())
  })

  it("explains a read that fails", async () => {
    server.use(
      http.get(api("/inbox"), () =>
        HttpResponse.json(
          { status: 500, detail: "the database is down" },
          { status: 500 }
        )
      )
    )
    await renderApp("/")
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Couldn't load what waits: the database is down"
    )
  })
})

describe("the count and the page's name (UI-007)", () => {
  it("shows on every screen, and follows an action taken elsewhere", async () => {
    const world = backend({ waiting: [waitingMerge(), waitingRun()] })
    server.use(
      http.get(api("/cases/:id/merge-suggestions"), () =>
        HttpResponse.json({
          items: [
            {
              id: "M1",
              reason: "same name",
              score: 0.8,
              entity_a: waitingMerge().a,
              entity_b: waitingMerge().b,
            },
          ],
        })
      )
    )
    await renderApp(`/cases/${makeCase().id}`)
    expect(
      await screen.findByRole("link", { name: "Waiting for you, 2 items" })
    ).toHaveAttribute("href", "/")
    await waitFor(() =>
      expect(document.title).toBe(
        "(2) Overview · Grain terminal fire · Heimdall"
      )
    )
    await userEvent
      .setup()
      .click(await screen.findByRole("button", { name: "Merge" }))
    await waitFor(() =>
      expect(document.title).toBe(
        "(1) Overview · Grain terminal fire · Heimdall"
      )
    )
    expect(world.calls).toHaveLength(1)
  })

  it("has a name for every page", async () => {
    const { router } = await renderApp("/login")
    expect(document.title).toBe("Sign in · Heimdall")
    const nameless = Object.values(router.routesById)
      .filter((r) => !r.children && !r.options.staticData?.title)
      .map((r) => r.id)
    expect(nameless).toEqual([])
  })
})

describe("the browser notification (UI-007)", () => {
  const shown: { title: string; options: NotificationOptions }[] = []
  class FakeNotification {
    static permission: NotificationPermission = "default"
    static answer: NotificationPermission = "granted"
    static async requestPermission() {
      return (FakeNotification.permission = FakeNotification.answer)
    }
    onclick: (() => void) | null = null
    constructor(title: string, options: NotificationOptions) {
      shown.push({ title, options })
    }
    close() {}
  }
  const hide = (hidden: boolean) =>
    vi.spyOn(document, "hidden", "get").mockReturnValue(hidden)

  afterEach(() => {
    shown.length = 0
    FakeNotification.permission = "default"
    FakeNotification.answer = "granted"
    vi.unstubAllGlobals()
    vi.restoreAllMocks()
  })

  const arrive = async (
    world: ReturnType<typeof backend>,
    queryClient: Awaited<ReturnType<typeof renderApp>>["queryClient"],
    waiting: InboxOut["waiting"]
  ) => {
    world.inbox = makeInbox({ waiting })
    const reads = world.reads
    await act(() => queryClient.invalidateQueries())
    await waitFor(() => expect(world.reads).toBeGreaterThan(reads))
  }

  it("is off until turned on, then tells only what is new and only in another tab", async () => {
    vi.stubGlobal("Notification", FakeNotification)
    const world = backend({ waiting: [waitingMerge()] })
    const { queryClient } = await renderApp("/")
    await list()
    const visibility = hide(true)
    await arrive(world, queryClient, [waitingMerge(), waitingRun()])
    expect(shown).toEqual([])

    visibility.mockReturnValue(false)
    const toggle = screen.getByRole("switch", {
      name: "Tell me when I'm in another tab",
    })
    expect(toggle).not.toBeChecked()
    await userEvent.setup().click(toggle)
    await waitFor(() => expect(toggle).toBeChecked())
    await arrive(world, queryClient, [waitingRun(), waitingProposals()])
    expect(shown).toEqual([])

    visibility.mockReturnValue(true)
    await arrive(world, queryClient, [waitingRun()])
    expect(shown).toEqual([])
    await arrive(world, queryClient, [waitingRun(), waitingInvestigation()])
    await waitFor(() => expect(shown).toHaveLength(1))
    // Nothing about the case leaves the browser.
    expect(shown[0].title).toBe("Something new waits for you")
    expect(shown[0].options.body).toBe("2 things wait in Heimdall.")
  })

  it("stays off and says so when the browser refuses", async () => {
    vi.stubGlobal("Notification", FakeNotification)
    FakeNotification.answer = "denied"
    backend({})
    await renderApp("/")
    const toggle = await screen.findByRole("switch")
    await userEvent.setup().click(toggle)
    expect(
      await screen.findByText(/Your browser blocks notifications/)
    ).toBeInTheDocument()
    expect(toggle).not.toBeChecked()
  })
})
