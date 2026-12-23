import { describe as group, expect, it } from "vitest"

import { makeInbox } from "@/test/msw"
import {
  ago,
  count,
  describe,
  inOrder,
  listed,
  nextAfter,
  outcome,
  summary,
  workTitle,
} from "./model"
import {
  finishedJob,
  runningJob,
  waitingAlerts,
  waitingInvestigation,
  waitingMerge,
  waitingProposals,
  waitingRun,
} from "./testing"
import { splitInbox } from "./use-inbox"

const titles: Record<string, string> = {
  revimg_yandex: "Yandex image search",
  web_search: "Web search",
}
const tool = (id: string) => titles[id] ?? id

group("what an item asks (UI-007)", () => {
  it("names the tool that needs a person, and why", () => {
    expect(describe(waitingRun({ adapter: "revimg_yandex" }), tool)).toEqual({
      title: "Yandex image search needs a person",
      detail: "Challenge on the results page",
    })
  })

  it.each([
    [
      { reason: "done" },
      "Check where harbor.webp was taken",
      "The agent finished: 2 places fit, led by South Quay",
    ],
    [
      { reason: "done", open_candidates: 1 },
      "Check where harbor.webp was taken",
      "The agent finished: only South Quay fits",
    ],
    [
      { reason: "done", open_candidates: 0, leading: null },
      "Decide how to go on with harbor.webp",
      "The agent finished: no place fits",
    ],
    [
      { reason: "step", open_candidates: 0, leading: null },
      "Check the agent's round on harbor.webp",
      "It waits for you before the next one: no place yet",
    ],
    [
      {
        reason: "outside_tools",
        tools: ["revimg_yandex", "web_search"],
        held_calls: 3,
      },
      "Decide: may the agent use outside tools on harbor.webp?",
      "Yandex image search and Web search, 3 calls. It waits for your answer",
    ],
    [
      { reason: "private_values", tools: ["web_search"], held_calls: 1 },
      "Decide: may the agent send private details of the case for harbor.webp?",
      "Web search, 1 call. It waits for your answer",
    ],
    [
      { reason: "budget.tool_calls" },
      "Decide: may the agent go on with harbor.webp?",
      "It has used up its tool calls: 2 places fit, led by South Quay",
    ],
    [
      { reason: "budget.minutes" },
      "Decide: may the agent go on with harbor.webp?",
      "Its time budget stopped it: 2 places fit, led by South Quay",
    ],
    [
      { reason: "round_failed", detail: "the model's answer was cut off" },
      "Look at a failed round on harbor.webp",
      "The model's answer was cut off",
    ],
    [
      { reason: null, detail: "" },
      "The agent waits for you on harbor.webp",
      "",
    ],
  ] as const)("says why an investigation waits: %o", (over, title, detail) => {
    const item = waitingInvestigation(over as object)
    expect(describe(item, tool)).toEqual({ title, detail })
  })

  it.each([
    ["plan", "Read its plan", "Nothing is looked up until you approve it"],
    ["done", "Check what it found", "The agent finished: 2 places fit"],
    ["step", "Let it take the next step", "It waits for you"],
    ["budget.usd", "Decide if it may go on", "Its cost budget stopped it"],
  ] as const)(
    "names a case investigation by its title: %s (AI-009)",
    (reason, asks, detail) => {
      const item = waitingInvestigation({
        reason,
        goal: "Who runs the shop, and since when?",
        title: "Who runs the shop?",
        subject: null,
      })
      const said = describe(item, tool)
      expect(said.title).toBe(`${asks}: Who runs the shop?`)
      expect(said.detail).toContain(detail)
    }
  )

  it("counts proposals by kind and asks about a merge", () => {
    expect(describe(waitingProposals(), tool)).toEqual({
      title: "Review 3 proposals from capture.txt",
      detail: "2 addresses, 1 user account",
    })
    expect(describe(waitingMerge(), tool).title).toBe(
      "Decide: are M. Sorel and Marc Sorel the same?"
    )
  })

  it("says what an alert is about, and how many there are (CORE-009)", () => {
    expect(describe(waitingAlerts(), tool)).toEqual({
      title: "Harbour news: 1 new page",
      detail: "Found by a monitor, the newest of 2 alerts",
    })
    expect(
      describe(waitingAlerts({ alert_kind: "integrity", alerts: 1 }), tool)
        .detail
    ).toBe("Stored evidence is damaged or missing")
    expect(
      describe(waitingAlerts({ alert_kind: "area", alerts: 1 }), tool).detail
    ).toBe("Seen in an area you watch")
  })

  it("shows a file without a name by its hash", () => {
    const subject = { sha256: "a".repeat(64), name: null }
    expect(describe(waitingInvestigation({ subject }), tool).title).toBe(
      "Check where aaaaaaaa…aaaa was taken"
    )
  })
})

group("the list", () => {
  const [run, inv, merge] = [
    waitingRun(),
    waitingInvestigation(),
    waitingMerge(),
  ]
  const later = (...items: { id: string; since: string }[]) => ({
    since: null,
    later: Object.fromEntries(items.map((i) => [i.id, i.since])),
  })

  it("leaves out what the operator paused, and doesn't count it", () => {
    const paused = waitingInvestigation({ id: "p", reason: "paused" })
    const inbox = splitInbox(
      makeInbox({ waiting: [run, paused, merge], waiting_total: 303 })
    )
    expect(inbox.waiting).toEqual([run, merge])
    expect(inbox.paused).toEqual([paused])
    expect(inbox.total).toBe(302)
  })

  it("puts Later at the end, and goes on with the next that isn't put off", () => {
    expect(inOrder([run, inv, merge], later(run))).toEqual([inv, merge, run])
    expect(nextAfter([run, inv, merge], run.id, later())).toBe(inv)
    expect(nextAfter([run, inv, merge], merge.id, later())).toBe(run)
    expect(nextAfter([inv, merge, run], merge.id, later(run))).toBe(inv)
    expect(nextAfter([inv, run], inv.id, later(run))).toBeUndefined()
  })

  it("sums up things and cases", () => {
    const inbox = splitInbox(makeInbox({ waiting: [run, waitingProposals()] }))
    expect(summary(inbox)).toBe("2 things in 2 cases")
    const damage = waitingAlerts({ case: null })
    expect(summary(splitInbox(makeInbox({ waiting: [damage] })))).toBe(
      "1 thing"
    )
  })
})

group("words", () => {
  it("counts", () => {
    expect(count(1, "person")).toBe("1 person")
    expect(count(2, "person")).toBe("2 people")
    expect(count(2, "company")).toBe("2 companies")
    expect(count(1200, "web page")).toBe("1,200 web pages")
    expect(listed(["a", "b", "c"])).toBe("a, b and c")
  })

  it("says how long ago in one unit", () => {
    const now = "2026-10-03T09:00:00Z"
    expect(ago("2026-10-03T08:59:40Z", now)).toBe("now")
    expect(ago("2026-10-03T08:20:00Z", now)).toBe("40 min")
    expect(ago("2026-10-02T16:00:00Z", now)).toBe("17 h")
    expect(ago("2026-10-01T09:00:00Z", now)).toBe("2 d")
    // A clock ahead of the server's.
    expect(ago("2026-10-03T09:00:05Z", now)).toBe("now")
  })

  it("names a job by its recipe or tools, and what it works on", () => {
    expect(workTitle(runningJob(), tool)).toBe(
      "Reverse image search: port.example"
    )
    const job = finishedJob({
      adapters: ["web_search"],
      about: {
        evidence: { sha256: "a".repeat(64), name: "a.png" },
        evidence_total: 3,
        text: null,
      },
    })
    expect(workTitle(job, tool)).toBe("Web search: a.png and 2 more")
  })

  it("says how a job ended", () => {
    const failure = {
      run_id: "r",
      adapter: "ti_rdap",
      error_class: "RateLimited",
      error_message: "the registry is busy",
    }
    expect(outcome(finishedJob())).toEqual({ text: "4 results", failed: false })
    expect(outcome(finishedJob({ results: 0 })).text).toBe("No results")
    expect(
      outcome(finishedJob({ status: "partial", failures: [failure] }))
    ).toEqual({ text: "4 results, 1 run failed", failed: true })
    expect(
      outcome(finishedJob({ status: "failed", failures: [failure] })).text
    ).toBe("Failed: the registry is busy")
    expect(
      outcome(
        finishedJob({
          status: "failed",
          failures: [{ ...failure, error_message: null }],
        })
      ).text
    ).toBe("Failed: RateLimited")
  })
})
