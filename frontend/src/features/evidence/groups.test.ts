import { describe, expect, it } from "vitest"

import { makeEntry, makeGroup } from "@/test/msw"
import {
  FOLD,
  filterOf,
  folded,
  groupName,
  readEvidenceSearch,
  sectionsOf,
  tileName,
} from "./groups"

const sha = (n: number) => n.toString(16).padStart(64, "0")
const entry = (n: number, over: Parameters<typeof makeEntry>[0] = {}) =>
  makeEntry({ sha256: sha(n), ...over })

describe("the address of the Evidence tab (UI-010)", () => {
  it("keeps what it knows and drops the rest", () => {
    expect(
      readEvidenceSearch({
        q: " quay ",
        kind: "image",
        origin: "capture",
        view: "list",
        sha: sha(1),
        other: "x",
      })
    ).toEqual({
      q: "quay",
      kind: "image",
      origin: "capture",
      view: "list",
      sha: sha(1),
    })
    expect(
      readEvidenceSearch({
        q: " ",
        kind: "cat",
        origin: 3,
        view: "x",
        sha: "1",
      })
    ).toEqual({})
    // The router reads digits as a number.
    expect(readEvidenceSearch({ q: 20261221 })).toEqual({ q: "20261221" })
  })

  it("asks the API only for the filters", () => {
    expect(filterOf({ sha: sha(1), view: "list" })).toEqual({})
    expect(filterOf({ q: "a", kind: "text", origin: "api" })).toEqual({
      q: "a",
      kind: ["text"],
      origin: ["api"],
    })
  })
})

describe("names", () => {
  it("says what was made from the original", () => {
    const made = (transform: Record<string, unknown> | null) =>
      tileName(
        entry(2, {
          derived_from_sha256: sha(1),
          original_name: "raw.bin",
          transform,
        })
      )
    expect(made({ op: "crop" })).toBe("Crop")
    expect(made({ op: "keyframe", timestamp_s: 65.2 })).toBe("Frame at 1:05.2")
    expect(made({ op: "constructor" })).toBe("raw.bin")
    expect(made(null)).toBe("raw.bin")
  })

  it("knows a captured page by its address, anything else by its file", () => {
    const page = {
      origin: "capture",
      source_url: "https://port.example/quay/",
      original_name: "screenshot.png",
    }
    expect(groupName(makeGroup([entry(1, page)]))).toBe("port.example/quay")
    expect(
      groupName(makeGroup([entry(1, { ...page, origin: "download" })]))
    ).toBe("screenshot.png")
  })
})

describe("sections", () => {
  it("puts neighbours of one file that came the same way together", () => {
    const run = { origin: "download", adapter: "media_thumbs", run_id: "R1" }
    const lone = (n: number, over = {}) => makeGroup([entry(n, over)])
    const withCrop = makeGroup([
      entry(5),
      entry(6, { derived_from_sha256: sha(5) }),
    ])
    const got = sectionsOf([
      lone(1),
      lone(2),
      lone(3, run),
      lone(4, run),
      lone(7, { ...run, run_id: "R2" }),
      withCrop,
      lone(8),
    ])
    expect(got.map((s) => s.items.map((i) => i.sha256))).toEqual([
      [sha(1), sha(2)],
      [sha(3), sha(4)],
      [sha(7)],
      [sha(5), sha(6)],
      [sha(8)],
    ])
  })

  it("leads with a page's screenshot and ends with what was made", () => {
    const group = makeGroup([
      entry(1, { mime: "text/html" }),
      entry(2),
      entry(3, { derived_from_sha256: sha(2) }),
    ])
    expect(sectionsOf([group])[0].items.map((i) => i.sha256)).toEqual([
      sha(2),
      sha(1),
      sha(3),
    ])
  })

  it("folds a long one without hiding a match or the chosen item", () => {
    const items = Array.from({ length: 40 }, (_, n) =>
      entry(n, { matches: n === 30 })
    )
    const got = folded(items, sha(35)).map((i) => i.sha256)
    expect(got).toHaveLength(FOLD)
    expect(got.slice(-2)).toEqual([sha(30), sha(35)])
    expect(got[0]).toBe(sha(0))
    expect(folded(items.slice(0, FOLD + 1), undefined)).toHaveLength(FOLD + 1)
  })
})
