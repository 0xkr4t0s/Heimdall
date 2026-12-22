import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it } from "vitest"

import type {
  AlertOut,
  MonitorKind,
  MonitorOut,
  RuleOut,
  RuleStartOut,
} from "@/api/gen/types.gen"
import {
  finishedJob,
  waitingAlerts,
  waitingRecipe,
} from "@/features/inbox/testing"
import { api, makeCase, makeInbox, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import {
  CHANNEL_KIND,
  RDAP_KIND,
  RECIPES,
  RULE_KINDS,
  SEARCH_KIND,
  makeAlert,
  makeMonitor,
  makeRule,
  makeStart,
} from "./testing"

let monitors: MonitorOut[]
let alerts: AlertOut[]
let rules: RuleOut[]
let kinds: MonitorKind[]
let starts: RuleStartOut[]
/** Bodies of the changing requests, by method. */
let sent: Record<string, unknown[]>

beforeEach(() => {
  monitors = [makeMonitor()]
  alerts = [makeAlert()]
  rules = []
  kinds = [SEARCH_KIND, RDAP_KIND]
  starts = []
  sent = { POST: [], PATCH: [], DELETE: [] }
  server.use(
    http.get(api("/monitors"), () => HttpResponse.json({ items: monitors })),
    http.get(api("/monitor-kinds"), () =>
      HttpResponse.json({
        items: kinds,
        min_every_s: 900,
        max_every_s: 7_776_000,
      })
    ),
    http.get(api("/alerts"), () =>
      HttpResponse.json({
        items: alerts,
        next_cursor: null,
        unseen_total: alerts.length,
      })
    ),
    http.get(api("/recipes"), () => HttpResponse.json(RECIPES)),
    http.get(api("/rule-kinds"), () => HttpResponse.json(RULE_KINDS)),
    http.get(api("/rules"), () => HttpResponse.json({ items: rules })),
    http.get(api("/rule-starts"), ({ request }) => {
      const asked = new URL(request.url).searchParams
      const items = starts.filter((s) =>
        (["rule_id", "alert_id", "job_id", "investigation_id"] as const).every(
          (key) => !asked.has(key) || asked.get(key) === s[key]
        )
      )
      return HttpResponse.json({ items, next_cursor: null })
    }),
    http.post(api("/rules"), async ({ request }) => {
      const body = (await request.json()) as Partial<RuleOut>
      sent.POST.push(body)
      const made = makeRule({ ...body, id: "rule2", active: false })
      rules = [...rules, made]
      return HttpResponse.json(made, { status: 201 })
    }),
    http.patch(api("/rules/:id"), async ({ request, params }) => {
      const body = (await request.json()) as Partial<RuleOut>
      sent.PATCH.push(body)
      rules = rules.map((r) => (r.id === params.id ? { ...r, ...body } : r))
      return HttpResponse.json(rules.find((r) => r.id === params.id))
    }),
    http.delete(api("/rules/:id"), ({ params }) => {
      sent.DELETE.push(params.id)
      rules = rules.filter((r) => r.id !== params.id)
      return new HttpResponse(null, { status: 204 })
    })
  )
})

const card = (name: string) => screen.findByRole("listitem", { name })

async function openFromAlert(user: ReturnType<typeof userEvent.setup>) {
  await user.click(
    within(await card(alerts[0].title)).getByRole("button", {
      name: "When this happens again…",
    })
  )
  return screen.findByRole("form", { name: "New rule" })
}

describe("making a rule (CORE-016)", () => {
  it("makes one from an alert, shows what it would have taken, and leaves it off", async () => {
    const user = userEvent.setup()
    const { router } = await renderApp("/monitors")
    const form = await openFromAlert(user)
    expect(within(form).getByLabelText("Name")).toHaveValue(
      "Domain pivot: Harbour news"
    )
    expect(within(form).getByLabelText("Domain")).toHaveValue("host")
    // The first page of the alert has no address, so the second is taken.
    expect(within(form).getByText("news.example")).toBeInTheDocument()
    expect(form).toHaveTextContent("At most 5 starts and $5.00 a day")

    const run = within(form).getByLabelText("AI per start, $")
    await user.clear(run)
    await user.type(run, "0.50")
    await user.click(within(form).getByRole("button", { name: "Save" }))

    const made = await card("Domain pivot: Harbour news")
    expect(sent.POST).toEqual([
      {
        case_id: "c1",
        name: "Domain pivot: Harbour news",
        monitor_id: "mon1",
        changes: ["new"],
        action: "recipe",
        recipe: "domain_pivot",
        input: { max_subdomains: 25 },
        take: { domain: "host" },
        run_usd: 0.5,
        day_starts: 5,
        day_usd: 5,
      },
    ])
    expect(sent.PATCH).toEqual([])
    expect(within(made).getByText("Off")).toBeInTheDocument()
    expect(router.state.location.search).toEqual({ rule: "rule2" })
    await user.click(within(made).getByRole("button", { name: "Turn on" }))
    expect(await within(made).findByText("On")).toBeInTheDocument()
    expect(sent.PATCH).toEqual([{ active: true }])
  })

  it("asks a video rule for its search engines, by name, and takes only those that are on", async () => {
    const user = userEvent.setup()
    await renderApp("/monitors")
    await user.click(await screen.findByRole("button", { name: "Add a rule" }))
    const form = await screen.findByRole("form", { name: "New rule" })
    await user.selectOptions(within(form).getByLabelText("Start"), "New video")
    const engines = within(form).getByRole("group", { name: "Search engines" })
    expect(within(engines).queryByLabelText("Google Lens")).toBeNull()
    await user.click(within(engines).getByLabelText("Yandex Images"))
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => expect(sent.POST).toHaveLength(1))
    expect(sent.POST[0]).toMatchObject({
      recipe: "new_video",
      input: { frames: "pick", engines: ["revimg_yandex"] },
      take: { url: "url" },
    })
  })

  it("drops what another monitor may not have when it listens to any of them", async () => {
    const user = userEvent.setup()
    await renderApp("/monitors")
    const form = await openFromAlert(user)
    const domain = within(form).getByLabelText("Domain")
    await user.selectOptions(domain, "The monitor's own query")
    expect(form).toHaveTextContent("harbour fire")
    await user.selectOptions(
      within(form).getByLabelText("When this finds something"),
      "Any monitor of the case"
    )
    expect(domain).toHaveValue("")
    await user.selectOptions(domain, "The site in its web address")
    await user.click(within(form).getByLabelText("Changed results"))
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => expect(sent.POST).toHaveLength(1))
    expect(sent.POST[0]).toMatchObject({
      monitor_id: null,
      changes: ["new", "changed"],
      take: { domain: "host" },
    })
  })

  const PHOTO = "ab".repeat(32)
  const channel = () => {
    kinds = [CHANNEL_KIND, SEARCH_KIND]
    monitors = [
      makeMonitor({
        name: "Harbour channel",
        adapter: "capture_channel",
        input: { channel: "@harbour" },
      }),
    ]
    const post = {
      change: "new",
      title: "Post",
      url: "https://t.me/harbour/3",
      evidence_sha256: "f".repeat(64),
      fields: [],
      values: { key: "k" },
    }
    alerts = [
      makeAlert({
        title: "Harbour channel: 2 new posts",
        payload: {
          counts: { new: 2, changed: 0, gone: 0 },
          photos: 2,
          changes: [post, { ...post, photos: [PHOTO, "cd".repeat(32)] }],
        },
      }),
    ]
  }

  it("starts the geolocation agent on a new photo of a followed channel", async () => {
    channel()
    const user = userEvent.setup()
    await renderApp("/monitors")
    expect(await card(alerts[0].title)).toHaveTextContent("2 photos saved")
    const form = await openFromAlert(user)
    await user.selectOptions(
      within(form).getByLabelText("Start"),
      "Geolocation agent"
    )
    expect(form).toHaveTextContent(
      "still asks you before it uses outside tools"
    )
    expect(
      within(form).getByRole("img", { name: "The photo it would take" })
    ).toHaveAttribute("src", `/api/evidence/${PHOTO}/content?case_id=c1`)
    expect(within(form).queryByLabelText("Domain")).toBeNull()
    // A photo costs more than a recipe's default allows.
    expect(form).toHaveTextContent("At most 5 starts and $10.00 a day")
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => expect(sent.POST).toHaveLength(1))
    expect(sent.POST[0]).toEqual({
      case_id: "c1",
      name: "Geolocation agent: Harbour channel",
      monitor_id: "mon1",
      changes: ["new"],
      action: "agent",
      input: {},
      take: { subject_sha256: "photo_sha256" },
      run_usd: 2,
      day_starts: 5,
      day_usd: 10,
    })
    expect(await card("Geolocation agent: Harbour channel")).toHaveTextContent(
      "start Geolocation agent with its first new photo"
    )
  })

  it("offers the agent, and photos, only where a monitor finds some", async () => {
    const user = userEvent.setup()
    const first = await renderApp("/monitors")
    let form = await openFromAlert(user)
    expect(
      within(form).getByRole("option", { name: /^Geolocation agent \(needs/ })
    ).toBeDisabled()
    await user.selectOptions(within(form).getByLabelText("Start"), "New video")
    const names = within(form)
      .getAllByRole("option")
      .map((o) => o.textContent)
    expect(names).toContain("The file saved from it")
    expect(names).not.toContain("Its first new photo")
    first.unmount()

    // Any monitor of the case may be one that does; the choice goes when this one is meant again.
    kinds = [CHANNEL_KIND, SEARCH_KIND]
    await renderApp("/monitors")
    form = await openFromAlert(user)
    const which = within(form).getByLabelText("When this finds something")
    await user.selectOptions(which, "Any monitor of the case")
    const start = within(form).getByLabelText("Start")
    await user.selectOptions(start, "Geolocation agent")
    expect(within(form).getByLabelText("Picture")).toHaveValue("photo_sha256")
    await user.selectOptions(which, "Harbour news")
    expect(within(form).queryByLabelText("Picture")).toBeNull()
    expect(start).toHaveValue("domain_pivot")
  })

  it("says when the alert would have started nothing", async () => {
    alerts = [
      makeAlert({
        payload: {
          changes: [
            { change: "new", title: "A", url: null, fields: [], values: {} },
          ],
        },
      }),
    ]
    const user = userEvent.setup()
    await renderApp("/monitors")
    const form = await openFromAlert(user)
    expect(within(form).getByRole("note")).toHaveTextContent(
      "would have started nothing"
    )
  })

  it("refuses limits that can't hold, and shows what the server refuses at its field", async () => {
    const user = userEvent.setup()
    server.use(
      http.post(api("/rules"), () =>
        HttpResponse.json(
          {
            status: 422,
            detail: "this rule can't work",
            errors: [
              { loc: ["body", "take", "domain"], msg: "not this one" },
              { loc: ["body", "monitor_id"], msg: "no such monitor" },
            ],
          },
          { status: 422 }
        )
      )
    )
    await renderApp("/monitors")
    const form = await openFromAlert(user)
    const save = within(form).getByRole("button", { name: "Save" })
    const day = within(form).getByLabelText("AI a day, $")
    await user.clear(day)
    await user.type(day, "0.5")
    expect(form).toHaveTextContent("At least what one start may spend")
    expect(save).toBeDisabled()
    await user.clear(day)
    await user.type(day, "3")
    await user.click(save)
    expect(await within(form).findByText("not this one")).toBeInTheDocument()
    expect(within(form).getByText("this rule can't work")).toBeInTheDocument()
    expect(within(form).getByText("no such monitor")).toBeInTheDocument()
  })

  it("offers none on an alert from a rule's own work", async () => {
    alerts = [makeAlert({ rule_start_id: "st1" })]
    await renderApp("/monitors")
    const found = await card(alerts[0].title)
    expect(found).toHaveTextContent("no rule starts on it")
    expect(
      within(found).queryByRole("button", { name: /happens again/ })
    ).toBeNull()
  })
})

describe("the rules (CORE-016)", () => {
  it("says what a rule does, what it used today and what came of its alerts", async () => {
    const user = userEvent.setup()
    rules = [makeRule({ today_starts: 5 })]
    starts = [
      makeStart(),
      makeStart({
        id: "st0",
        alert_id: "al0",
        alert_title: "An earlier alert",
        outcome: "skipped",
        reason: "the alert has no host",
        job_id: null,
        job_status: null,
      }),
    ]
    await renderApp("/monitors")
    const rule = await card("Look up new sites")
    expect(rule).toHaveTextContent(
      "When Harbour news finds something new, start Domain pivot with the site in its web address"
    )
    expect(rule).toHaveTextContent(
      "Today 5 of 5 starts and $1.25 of $5.00, at most $1.00 each"
    )
    expect(rule).toHaveTextContent("Its limit for today is reached")
    await user.click(within(rule).getByRole("button", { name: "What it did" }))
    const did = await within(rule).findByRole("list", { name: "What it did" })
    expect(
      within(did).getByRole("link", { name: "Open what it started" })
    ).toHaveAttribute("href", "/cases/c1/jobs/job9")
    expect(did).toHaveTextContent("1 more in the alert, not looked at")
    expect(did).toHaveTextContent(
      "Nothing started: the alert doesn't have the site in its web address"
    )
  })

  it("changes one without losing the fields the form fills from the alert", async () => {
    const user = userEvent.setup()
    rules = [makeRule({ input: { domain: "port.example" }, take: {} })]
    await renderApp("/monitors")
    await user.click(
      within(await card("Look up new sites")).getByRole("button", {
        name: "Change",
      })
    )
    const form = await screen.findByRole("form", { name: "Change the rule" })
    expect(within(form).getByLabelText("Domain, every time")).toHaveValue(
      "port.example"
    )
    await user.selectOptions(
      within(form).getByLabelText("Domain"),
      "The site in its web address"
    )
    const starts = within(form).getByLabelText("Starts a day")
    await user.clear(starts)
    await user.type(starts, "2")
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => expect(sent.PATCH).toHaveLength(1))
    expect(sent.PATCH[0]).toEqual({
      name: "Look up new sites",
      changes: ["new"],
      input: {},
      take: { domain: "host" },
      run_usd: 1,
      day_starts: 2,
      day_usd: 5,
    })
  })

  it("shows a chosen engine that is off, so that it can be taken off", async () => {
    const user = userEvent.setup()
    rules = [
      makeRule({
        recipe: "new_video",
        input: {
          frames: "pick",
          engines: ["revimg_google_lens", "revimg_yandex"],
        },
        take: { url: "url" },
      }),
    ]
    await renderApp("/monitors")
    await user.click(
      within(await card("Look up new sites")).getByRole("button", {
        name: "Change",
      })
    )
    const form = await screen.findByRole("form", { name: "Change the rule" })
    const off = within(form).getByLabelText("Google Lens (off now)")
    expect(off).toBeChecked()
    await user.click(off)
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => expect(sent.PATCH).toHaveLength(1))
    expect(sent.PATCH[0]).toMatchObject({
      input: { engines: ["revimg_yandex"] },
    })
  })

  it("lets the limits of a rule on the agent be changed", async () => {
    const user = userEvent.setup()
    rules = [
      makeRule({
        action: "agent",
        recipe: null,
        input: {},
        take: { subject_sha256: "evidence_sha256" },
      }),
    ]
    await renderApp("/monitors")
    await user.click(
      within(await card("Look up new sites")).getByRole("button", {
        name: "Change",
      })
    )
    const form = await screen.findByRole("form", { name: "Change the rule" })
    expect(form).toHaveTextContent("Geolocation agent")
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => expect(sent.PATCH).toHaveLength(1))
    expect(sent.PATCH[0]).toMatchObject({
      input: {},
      take: { subject_sha256: "evidence_sha256" },
    })
  })

  it("deletes one, and names the rules that go with a monitor", async () => {
    const user = userEvent.setup()
    rules = [makeRule()]
    await renderApp("/monitors")
    const watched = await card("Harbour news")
    await card("Look up new sites")
    await user.click(within(watched).getByRole("button", { name: "Delete" }))
    const warning = await screen.findByRole("alertdialog")
    expect(warning).toHaveTextContent(
      "and so is the rule on it: Look up new sites"
    )
    await user.click(within(warning).getByRole("button", { name: "Cancel" }))
    await user.click(
      within(await card("Look up new sites")).getByRole("button", {
        name: "Delete",
      })
    )
    await user.click(await screen.findByRole("button", { name: "Delete rule" }))
    expect(await screen.findByText(/^No rules yet/)).toBeInTheDocument()
    expect(sent.DELETE).toEqual(["rule1"])
  })
})

describe("work a rule started", () => {
  const link = { name: "Look up new sites" }

  it("is marked on the alert and on the job", async () => {
    rules = [makeRule()]
    starts = [makeStart()]
    const first = await renderApp("/monitors")
    const did = await within(await card(alerts[0].title)).findByRole("list", {
      name: "What rules did",
    })
    expect(within(did).getByRole("link", link)).toHaveAttribute(
      "href",
      "/monitors?rule=rule1"
    )
    expect(did).toHaveTextContent("Succeeded")
    first.unmount()

    server.use(
      http.get(api("/jobs/:id"), () =>
        HttpResponse.json(
          makeJob({
            id: "job9",
            recipe: "domain_pivot",
            status: "succeeded",
            input: { domain: "news.example" },
            runs: [],
            recipe_run: { phase: "done", steps: [], question: null },
          })
        )
      )
    )
    await renderApp(`/cases/${makeCase().id}/jobs/job9`)
    expect(await screen.findByText(/^Started by the rule/)).toContainElement(
      screen.getByRole("link", link)
    )
  })

  it("is marked in Waiting for you, with what came of the alert (UI-007)", async () => {
    const user = userEvent.setup()
    rules = [makeRule()]
    starts = [
      makeStart(),
      makeStart({ id: "st5", job_id: "J5", alert_id: "x" }),
    ]
    server.use(
      http.get(api("/inbox"), () =>
        HttpResponse.json(
          makeInbox({
            waiting: [
              waitingRecipe(),
              waitingAlerts({ monitor_id: "mon1", alert_ids: ["al1"] }),
            ],
            finished: [
              finishedJob({ job_id: "job9", recipe: "domain_pivot" }),
              finishedJob({ id: "job:J4", job_id: "J4" }),
            ],
          })
        )
      )
    )
    await renderApp("/")
    const options = await screen.findAllByRole("option")
    await waitFor(() =>
      expect(options[0]).toHaveTextContent(
        "started by the rule Look up new sites"
      )
    )
    expect(options[1]).not.toHaveTextContent("started by")
    const ended = within(screen.getByRole("region", { name: /^Finished/ }))
    await waitFor(() =>
      expect(ended.getAllByText(/started by the rule/)).toHaveLength(1)
    )
    await user.click(options[1])
    expect(
      await screen.findByRole("link", { name: "Open what it started" })
    ).toHaveAttribute("href", "/cases/c1/jobs/job9")
    await user.click(
      screen.getByRole("button", { name: "When this happens again…" })
    )
    expect(
      await screen.findByRole("form", { name: "New rule" })
    ).toBeInTheDocument()
  })

  it("leads from a rule that started nothing to the rule", async () => {
    alerts = [
      makeAlert({
        id: "al1",
        kind: "rule",
        monitor_id: null,
        title: "Look up new sites: an alert came in and nothing was started",
        payload: { rule_id: "rule1", error: "its limit of 5 a day is reached" },
      }),
    ]
    server.use(
      http.get(api("/inbox"), () =>
        HttpResponse.json(
          makeInbox({
            waiting: [
              waitingAlerts({
                alert_kind: "rule",
                monitor_id: null,
                alert_ids: ["al1"],
                alerts: 1,
              }),
            ],
          })
        )
      )
    )
    await renderApp("/")
    expect(
      await screen.findByRole("link", { name: /^Go to the rule/ })
    ).toHaveAttribute("href", "/monitors?rule=rule1")
  })
})
