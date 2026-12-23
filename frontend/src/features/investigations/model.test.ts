import { describe, expect, it } from "vitest"

import {
  acceptedWith,
  allLookups,
  caseInvestigation as asCase,
  caseStatusText,
  findingsOf,
  foldedText,
  isOpen,
  modelGot,
  namedBy,
  planProgress,
  planToDecide,
  propertyName,
  readTrail,
  runActions,
  runIds,
  runLine,
  whatLeft,
} from "./model"
import {
  agentState,
  approved,
  caseInvestigation,
  names,
  person,
  pictureInvestigation,
  place,
  plan,
  planned,
  proposals,
  seat,
  shop,
  steps,
} from "./testing"

const found = findingsOf(proposals, [place], [names])
const trail = readTrail(steps, found)
const waiting = (reason: string, detail = "") =>
  caseInvestigation({
    status: "waiting",
    agent: agentState({
      phase: "idle",
      calls: [],
      wait: { reason, detail, since: "2026-10-03T09:08:00Z", tools: [] },
    } as never),
  })

describe("what it does and waits for", () => {
  it("is a case investigation only with a goal", () => {
    expect(asCase(caseInvestigation())?.goal).toContain("lanternfish.example")
    expect(asCase(pictureInvestigation())).toBeNull()
  })

  it("has a plan to decide on only while it waits for that", () => {
    expect(planToDecide(planned())).toEqual(plan)
    expect(planToDecide(caseInvestigation())).toBeNull()
  })

  it("lets the operator stop it, and not go on, while a plan waits", () => {
    expect(runActions(planned())).not.toContain("resume")
    expect(runActions(planned())).not.toContain("next")
    expect(runActions(caseInvestigation())).toEqual(["pause", "cancel"])
    expect(runActions(waiting("done"))).toContain("resume")
  })

  it("says it in one sentence", () => {
    const titles = { ti_crtsh: "Certificate search" }
    expect(runLine(caseInvestigation(), titles)?.text).toBe(
      "It waits for Certificate search."
    )
    expect(runLine(planned(), titles)).toEqual({
      tone: "warning",
      text: "It waits for your answer on its plan.",
    })
    expect(runLine(waiting("round_failed", "No key."), titles)?.text).toBe(
      "It stopped: No key."
    )
    expect(runLine(caseInvestigation({ status: "closed" }), titles)).toBeNull()
    expect(caseStatusText(planned())).toBe("Read its plan")
    expect(caseStatusText(waiting("done"))).toBe("Finished")
  })
})

describe("the trail, to read", () => {
  it("is newest first, with what was found under what the agent said then", () => {
    expect(trail.map((e) => e.text || foldedText(e, (t) => t))).toEqual([
      expect.stringContaining("Two of the domains"),
      expect.stringContaining("The three domains come first"),
      "You approved the plan, without 1 step",
      "2 looks into the case",
      "You started it",
      "You opened the investigation",
    ])
    expect(trail[0].findings.map((f) => f.id)).toEqual([
      person.id,
      shop.id,
      seat.id,
      place.id,
    ])
    expect(trail[2].detail).toBe("No searches by name yet.")
  })

  it("folds the lookups of one step into a line", () => {
    const name = (tool: string) => ({ ti_rdap: "Registry" })[tool] ?? tool
    expect(foldedText(trail[1], name)).toBe("3 lookups on Registry, 1 failed")
    expect(foldedText(trail[0], name)).toBe("1 lookup running")
  })

  it("keeps what came of each lookup, and what was kept from the agent", () => {
    const [first, second, third] = trail[1].lookups
    expect(first).toMatchObject({
      state: "succeeded",
      outcome: "Registered 2026-02-11",
      jobId: "JOB2.1",
      withheld: 0,
    })
    expect(second.withheld).toBe(1)
    expect(third).toMatchObject({
      state: "failed",
      outcome: "Failed: The registry answered 429.",
    })
  })

  it("shows a lookup whose earlier steps aren't loaded", () => {
    const late = readTrail(steps.slice(10), [])
    expect(allLookups(late).map((l) => l.id)).toEqual([
      "3.1",
      "2.1",
      "2.2",
      "2.3",
    ])
  })

  it("puts a finding from before the first loaded step on its own", () => {
    const early = readTrail(steps.slice(15), found)
    expect(early.flatMap((e) => e.findings)).toHaveLength(4)
  })
})

describe("the plan", () => {
  const lookups = allLookups(trail)
  it("tells how far a step is", () => {
    expect(approved.steps.map((s) => planProgress(s, lookups))).toEqual([
      { state: "used", text: "3 lookups, 1 failed" },
      { state: "running", text: "1 lookup, 1 running" },
      { state: "open", text: "Not used yet" },
    ])
  })

  it("counts no call that was refused", () => {
    const refused = lookups.map((l) => ({ ...l, state: "refused" as const }))
    expect(planProgress(approved.steps[0], refused).state).toBe("open")
  })
})

describe("what it found", () => {
  it("knows its proposals by their run", () => {
    expect(runIds(steps).has(person.run_id)).toBe(true)
    expect(runIds(steps).has("another")).toBe(false)
  })

  it("leaves out the hint that only names a place", () => {
    expect(found.map((f) => f.kind)).toEqual([
      "proposal",
      "proposal",
      "proposal",
      "place",
    ])
    expect(namedBy(place, [names])?.quote).toContain("Port Verra")
  })

  it("is open until it is decided on", () => {
    const decided = new Map([[person.id, { how: "accepted" as const }]])
    expect(found.filter((f) => isOpen(f, decided)).map((f) => f.id)).toEqual([
      shop.id,
      seat.id,
      place.id,
    ])
  })

  it("accepts with a link what the link points at", () => {
    const ids = (list: { id: string }[]) => list.map((p) => p.id).sort()
    expect(ids(acceptedWith(seat, proposals))).toEqual(
      ids([person, shop, seat])
    )
    expect(acceptedWith(person, proposals)).toEqual([person])
    // What the graph has already isn't brought along.
    const live = { ...shop, entity_live: true }
    expect(ids(acceptedWith(seat, [person, live, seat]))).toEqual(
      ids([person, seat])
    )
  })

  it("names a property in words", () => {
    expect(propertyName("birthDate")).toBe("Birth date")
  })
})

describe("what left the machine", () => {
  const lookups = allLookups(trail)
  it("lists each service with what it was asked", () => {
    const sent = whatLeft(steps, lookups, approved)
    expect(sent.services.map((s) => [s.tool, s.calls])).toEqual([
      ["ti_rdap", 3],
      ["ti_crtsh", 1],
    ])
    expect(sent).toMatchObject({ answers: 3, texts: 1, pictures: 0, files: [] })
    expect(modelGot(sent)).toContain("1 text of the case")
  })

  it("counts a tool that stays here apart, and an unknown one as sending", () => {
    const [one] = lookups
    const calls = [
      { ...one, tool: "media_c2pa" },
      { ...one, tool: "brand_new" },
      { ...one, tool: "ti_dns", started: false },
    ]
    const sent = whatLeft(steps, calls, approved)
    expect(sent.local).toEqual(["media_c2pa"])
    expect(sent.services.map((s) => s.tool)).toEqual(["brand_new"])
  })

  it("names the files of the case that were handed out", () => {
    const sha = "ab".repeat(32)
    const calls = [
      { ...lookups[0], tool: "brand_new", input: { evidence_sha256: sha } },
    ]
    expect(whatLeft(steps, calls, approved).files).toEqual([sha])
  })
})
