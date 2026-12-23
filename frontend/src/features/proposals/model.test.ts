import { describe, expect, it } from "vitest"

import type { DecisionOut, ProposalOut } from "@/api/gen/types.gen"
import {
  bySource,
  choiceOf,
  nextOpen,
  NO_DRAFT,
  partWith,
  passageOf,
  segmentsOf,
  STEP,
  toUnits,
  valueIn,
} from "./model"

const st = (id: number, value: string, sha: string | null) => ({
  id,
  prop: "name",
  prop_type: "name",
  value,
  evidence_sha256: sha,
  confidence: 0.7,
  ai_meta: null,
})
const open = (id: string, ...statements: ReturnType<typeof st>[]) =>
  ({
    id,
    caption: statements[0].value,
    statements,
    targets: {},
  }) as unknown as ProposalOut
const decided = (id: string, ...proposals: ProposalOut[]) =>
  ({ id, action: "accept", proposals }) as unknown as DecisionOut

describe("the list by source (UI-014)", () => {
  it("keeps a proposal's place when it is decided", () => {
    const [a, b, c] = [
      open("a", st(1, "A", "s1")),
      open("b", st(2, "B", "s1")),
      open("c", st(3, "C", "s2")),
    ]
    const order = (groups: ReturnType<typeof bySource>) =>
      groups.map((g) => [g.sha256, g.left, ...g.entries.map((e) => e.id)])
    expect(order(bySource([c, b, a], []))).toEqual([
      ["s2", 1, "c"],
      ["s1", 2, "a", "b"],
    ])
    expect(order(bySource([c, b], [decided("d", a)]))).toEqual([
      ["s2", 1, "c"],
      ["s1", 1, "a", "b"],
    ])
    // Open again counts more than what was decided once.
    expect(bySource([a], [decided("d", a)])[0].left).toBe(1)
  })

  it("goes on to the next that waits, round the end", () => {
    const [group] = bySource(
      [open("a", st(1, "A", "s")), open("c", st(3, "C", "s"))],
      [decided("d", open("b", st(2, "B", "s")))]
    )
    expect(nextOpen(group.entries, "a")?.id).toBe("c")
    expect(nextOpen(group.entries, "c")?.id).toBe("a")
    expect(nextOpen(group.entries, "c", new Set(["a"]))).toBeUndefined()
  })

  it("sends only the lines that are ticked, with their edits", () => {
    const p = open("a", st(1, "A", "s"), st(2, "B", "s"))
    expect(choiceOf(p, NO_DRAFT)).toEqual({
      id: "a",
      statement_ids: [1, 2],
      edits: {},
    })
    expect(choiceOf(p, { off: [2], edits: { 1: "X", 2: "Y" } })).toEqual({
      id: "a",
      statement_ids: [1],
      edits: { "1": "X" },
    })
  })
})

describe("passages in the text", () => {
  const find = (
    text: string,
    cite: { quote?: string; start?: number; end?: number },
    offset = 0
  ) => {
    const span = passageOf(text, toUnits(text), offset, cite)
    return span && text.slice(span.start, span.end)
  }

  it("counts characters as the API does", () => {
    const text = "\u{1F6A2}\u{1F6A2} Ann met Ann"
    expect(find(text, { quote: "Ann", start: 11, end: 14 })).toBe("Ann")
    expect(passageOf(text, toUnits(text), 0, { start: 11, end: 14 })).toEqual({
      start: 13,
      end: 16,
    })
    // The same place in a part that starts at character 3.
    expect(
      passageOf(text.slice(5), toUnits(text.slice(5)), 3, {
        quote: "Ann",
        start: 11,
        end: 14,
      })
    ).toEqual({ start: 8, end: 11 })
  })

  it("looks for the quote when the place is missing or wrong", () => {
    expect(
      find("so Ann  Lee\nleft (now)", { quote: "ann lee left (NOW)" })
    ).toBe("Ann  Lee\nleft (now)")
    expect(find("so Ann left", { quote: "Ann", start: 0, end: 3 })).toBe("Ann")
    expect(find("so Ann left", { quote: "Bob" })).toBeNull()
    expect(find("so Ann left", {})).toBeNull()
    expect(find("so Ann left", { quote: "  " })).toBeNull()
  })

  it("marks the value where the passage has it word for word", () => {
    const text = "Ann said: Ann, born 3 March 1980"
    expect(valueIn(text, { start: 10, end: 32 }, "ann")).toEqual({
      start: 10,
      end: 13,
    })
    expect(valueIn(text, { start: 10, end: 32 }, "1980-03-03")).toBeNull()
  })

  it("cuts the text where marks begin and end", () => {
    const segments = segmentsOf("0123456789", [
      { start: 2, end: 8, kind: "passage", entryId: "a" },
      { start: 4, end: 6, kind: "value", entryId: "a" },
      { start: 5, end: 9, kind: "name", entryId: "b" },
    ])
    expect(segments.map((s) => [s.text, s.passage, s.value, s.names])).toEqual([
      ["01", false, false, null],
      ["23", true, false, null],
      ["4", true, true, null],
      ["5", true, true, "b"],
      ["67", true, false, "b"],
      ["8", false, false, "b"],
      ["9", false, false, null],
    ])
  })

  it("asks for the part that has the passage", () => {
    expect(partWith(undefined)).toBe(0)
    expect(partWith(STEP - 1)).toBe(0)
    expect(partWith(STEP + 5)).toBe(STEP)
  })
})
