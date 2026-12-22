import { describe, expect, it } from "vitest"

import type { AcrossEdge } from "@/api/gen/types.gen"
import { makeItem, vocabulary } from "@/features/explore/testing"
import {
  around,
  filesOf,
  linkGroups,
  readAt,
  reasons,
  sayings,
  valuesOf,
} from "./model"
import {
  CRANE,
  jane,
  janet,
  makeAcross,
  makeEntity,
  makeProperty,
  said,
  SHA,
} from "./testing"

const edge = (more: Partial<AcrossEdge>): AcrossEdge => ({
  source: jane,
  target: makeEntity("e-quay", "Quay Ltd", "Company"),
  relation: null,
  schema: "Ownership",
  prop: null,
  directed: true,
  sources: ["operator"],
  evidence: [],
  ...more,
})
const self = new Set(["e-jane", "e-janet"])

describe("One thing across cases, the model (GRAPH-013)", () => {
  it("reads only whole days and times from an address", () => {
    expect(readAt("2026-12-20")).toBe("2026-12-20")
    expect(readAt("2026-12-20T10:00:00Z")).toBe("2026-12-20T10:00:00Z")
    for (const bad of ["2026-02-31", "2026-13-01", "yesterday", 2026, null])
      expect(readAt(bad)).toBeUndefined()
  })

  it("says why each is there, also when another case ties it in", () => {
    const third = {
      ...jane,
      ...makeEntity("e-j3", "J. Doe", "Person", { id: "c3", title: "Third" }),
    }
    const page = makeAcross({
      entities: [jane, janet, third],
      links: [
        { a: "e-jane", b: "e-janet", why: "stated" },
        { a: "e-j3", b: "e-janet", why: "identifier" },
      ],
    })
    expect([...reasons(page)]).toEqual([
      ["e-janet", "you said so"],
      ["e-j3", "same identifier as the one in Harbour crane"],
    ])
  })

  it("puts what one entity says of a value on one line", () => {
    const lines = sayings([
      said(jane, { known_since: "2026-12-05T10:00:00Z", confidence: 0.5 }),
      said(janet, { retracted_at: "2026-12-21T10:00:00Z" }),
      said(jane, {
        source: "ti_rdap",
        evidence_sha256: SHA,
        confidence: 0.8,
        known_since: "2026-12-03T10:00:00+02:00",
        retracted_at: "2026-12-22T10:00:00Z",
      }),
    ])
    expect(lines).toEqual([
      {
        entityId: "e-jane",
        caseId: jane.case.id,
        sources: ["operator", "ti_rdap"],
        since: "2026-12-03T10:00:00+02:00",
        confidence: 0.8,
        evidence: [SHA],
        // One still stands.
        retractedAt: null,
      },
      expect.objectContaining({
        entityId: "e-janet",
        retractedAt: "2026-12-21T10:00:00Z",
      }),
    ])
  })

  it("lists what disagrees first, and leaves to the links only what they have", () => {
    const account = makeEntity("e-acc", "@jane", "UserAccount")
    const owners = makeProperty("owner", "Owner", [
      ["e-acc", [said(jane)]],
      ["e-gone", [said(jane)]],
    ])
    owners.values[0].entity = account
    owners.values[1].entity = makeEntity("e-gone", "Gone")
    const page = makeAcross()
    page.properties.unshift(owners)
    page.linked = [edge({ target: account, prop: "owner" })]
    const values = valuesOf(page)
    expect(values.map((p) => p.name)).toEqual([
      "birthDate",
      "owner",
      "name",
      "email",
    ])
    expect(values[1].values.map((v) => v.value)).toEqual(["e-gone"])
    expect(values[1].total).toBe(1)
  })

  it("names a link by what the other end is to it", () => {
    const relation = makeEntity("e-own", "", "Ownership")
    const groups = linkGroups(
      [
        edge({ relation }),
        edge({ relation, source: makeEntity("e-boss", "Boss"), target: janet }),
        edge({
          source: makeEntity("e-acc", "@jane", "UserAccount"),
          target: jane,
          prop: "owner",
        }),
      ],
      self,
      vocabulary
    )
    expect(groups.map((g) => [g.label, g.rows[0].other.id])).toEqual([
      ["Ownership (asset)", "e-quay"],
      ["Ownership (owner)", "e-boss"],
      ["User account (this is its owner)", "e-acc"],
    ])
  })

  it("gathers its files once a case, its own before those it only cites", () => {
    const photo = makeItem("e-photo", "Quay photo", "Image", {
      values: { contentHash: ["b".repeat(64), "not a hash"] },
    })
    const own = "c".repeat(64)
    const page = makeAcross({
      linked: [edge({ evidence: [SHA] })],
    })
    page.properties.push(
      makeProperty("contentHash", "Checksum", [[own, [said(jane)]]])
    )
    expect(filesOf(page, [photo])).toEqual([
      { sha256: own, caseId: jane.case.id, why: "This file" },
      {
        sha256: "b".repeat(64),
        caseId: photo.case.id,
        why: "Linked: Quay photo",
      },
      { sha256: SHA, caseId: CRANE.id, why: "Source of e-mail" },
      { sha256: SHA, caseId: jane.case.id, why: "Source of a link" },
    ])
    expect(around(page)).toEqual(["e-jane", "e-janet", "e-quay"])
  })
})
