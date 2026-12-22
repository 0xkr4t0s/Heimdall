import { describe, expect, it } from "vitest"

import type { EntitySetOut, ExploreSet } from "@/api/gen/types.gen"
import { openedSet } from "./model"
import { namedLists, startedFrom, takesStart, withOpenStart } from "./starts"
import { vocabulary } from "./testing"

const steps: ExploreSet = {
  find: {
    where: [
      {
        linked: {
          by: ["Ownership"],
          to: { find: { where: [{ linked: { to: { ids: ["jane"] } } }] } },
        },
      },
      { not: { in: { ids: ["jane"] } } },
      { in: { ids: ["quay", "dock"] } },
    ],
  },
}
const saved = (more: Partial<EntitySetOut> = {}): EntitySetOut => ({
  id: "s1",
  name: "Owners",
  note: "",
  kind: "query",
  case_id: null,
  set: steps,
  columns: ["country"],
  sort: [],
  size: null,
  starts_from: [],
  created_at: "2026-12-22T10:00:00Z",
  updated_at: "2026-12-22T10:00:00Z",
  ...more,
})

describe("searches with an open start (GRAPH-012)", () => {
  it("finds what a search starts from, however deep, each once", () => {
    expect(namedLists(steps)).toEqual([["jane"], ["quay", "dock"]])
    expect(
      namedLists({ find: { where: [{ type: { is: ["Person"] } }] } })
    ).toEqual([])
  })

  it("opens every place that names them, and only those", () => {
    expect(withOpenStart(steps, ["jane"], ["Person"])).toEqual({
      find: {
        where: [
          {
            linked: {
              by: ["Ownership"],
              to: {
                find: {
                  where: [{ linked: { to: { start: { is: ["Person"] } } } }],
                },
              },
            },
          },
          { not: { in: { start: { is: ["Person"] } } } },
          { in: { ids: ["quay", "dock"] } },
        ],
      },
    })
  })

  it("is offered to what it takes", () => {
    const people = saved({ starts_from: ["LegalEntity"] })
    expect(takesStart(people, "Person", vocabulary)).toBe(true)
    expect(takesStart(people, "Domain", vocabulary)).toBe(false)
    expect(takesStart(saved(), "Domain", vocabulary)).toBe(true)
    expect(takesStart(saved({ starts_from: null }), "Person", vocabulary)).toBe(
      false
    )
  })

  it("runs without becoming the saved set, which could then be saved over", () => {
    const search = startedFrom(saved(), ["omar"])
    expect(search).toEqual({
      where: [
        { in: { run: { set: { saved: "s1" }, from: { ids: ["omar"] } } } },
      ],
      columns: ["country"],
    })
    expect(openedSet(saved()).set).toBe("s1")
  })
})
