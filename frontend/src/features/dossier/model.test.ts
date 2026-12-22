import { expect, test } from "vitest"

import {
  boldParts,
  explorerSearch,
  moved,
  newId,
  parseText,
  putInText,
  shows,
  slashAt,
  viewOf,
  type Block,
} from "./model"
import { readChoice, setFrom } from "./set-choice"

const CASE = "01K6CASE000000000000000001"
const text = (id: string, words = id): Block => ({
  id,
  kind: "text",
  text: words,
})
const entity: Block = { id: "e", kind: "entity", entity: "x" }
const ids = (blocks: Block[]) => blocks.map((b) => b.id).join("")

test("CORE-017: a block moves before another one, or to the end", () => {
  const all = ["a", "b", "c", "d"].map((id) => text(id))
  expect(ids(moved(all, 0, 2))).toBe("bacd")
  expect(ids(moved(all, 0, 4))).toBe("bcda")
  expect(ids(moved(all, 3, 0))).toBe("dabc")
  // Where it already is, or nowhere.
  for (const [from, to] of [
    [1, 1],
    [1, 2],
    [9, 0],
  ])
    expect(moved(all, from, to)).toBe(all)
})

test("CORE-017: a heading or caption doesn't change what a block shows", () => {
  const map: Block = { id: "m", kind: "map", set: { ids: ["x"] } }
  expect(shows({ ...map, id: "n", heading: "Ports" })).toBe(shows(map))
  expect(shows({ ...map, view: [1, 2, 3, 4] })).not.toBe(shows(map))
  expect(newId()).toMatch(/^[0-9A-Z]{26}$/)
  expect(newId()).not.toBe(newId())
})

test("CORE-017: a block goes into a text where it was asked for", () => {
  const put = (words: string, at: number, more: Block[] = []) =>
    putInText([text("t", words), ...more], "t", at, entity).map((b) =>
      b.kind === "text" ? b.text : b.kind
    )
  expect(put("One\n\nTwo", 5)).toEqual(["One", "entity", "Two"])
  // Nothing before it: the text stays below. Last of all: a place to go on writing.
  expect(put("Two", 0)).toEqual(["entity", "Two"])
  expect(put("One\n", 4)).toEqual(["One", "entity", ""])
  expect(put("One\n", 4, [text("u")])).toEqual(["One", "entity", "u"])
  const split = putInText([text("t", "One\nTwo")], "t", 4, entity)
  expect(split[0].id).toBe("t")
  expect(split[2].id).not.toBe("t")
})

test('CORE-017: "/" counts at the start of a line only', () => {
  expect(slashAt("/", 1)).toEqual({ start: 0, words: "" })
  expect(slashAt("a\n/Ma", 5)).toEqual({ start: 2, words: "ma" })
  expect(slashAt("and/or", 6)).toBeNull()
  expect(slashAt("/etc/hosts", 10)).toBeNull()
  expect(slashAt("/map\nx", 6)).toBeNull()
})

test("CORE-017: text reads as in the report", () => {
  expect(boldParts("a **b** c")).toEqual([
    { text: "a ", bold: false },
    { text: "b", bold: true },
    { text: " c", bold: false },
  ])
  // A star that opens nothing is a star.
  for (const raw of ["2 ** 3 ** 4", "**open", "****"])
    expect(boldParts(raw)).toEqual([{ text: raw, bold: false }])
  const parts = parseText("# One\nline\nmore\n\n- a\n- b\n#not")
  expect(parts.map((p) => p.kind)).toEqual([
    "heading",
    "paragraph",
    "list",
    "paragraph",
  ])
  expect(parts[1]).toMatchObject({ lines: [{ end: 10 }, { end: 15 }] })
})

test("CORE-017: a form reads back the set it wrote", () => {
  const none = { from: "type", type: "", saved: "", ids: [] } as const
  for (const choice of [
    { ...none, ids: [] },
    { ...none, ids: [], type: "Company" },
    { ...none, ids: [], from: "saved" as const, saved: "s1" },
    { ...none, from: "chosen" as const, ids: ["x", "y"] },
  ])
    expect(readChoice(setFrom(choice, CASE, undefined), CASE)).toEqual(choice)
  // A search that no form can write stays what it is.
  const search = { find: { where: [{ mark: ["not_checked" as const] }] } }
  const kept = readChoice(search, CASE)
  expect(kept.from).toBe("search")
  expect(setFrom(kept, CASE, search)).toBe(search)
  expect(
    setFrom({ ...none, from: "chosen", ids: [] }, CASE, undefined)
  ).toBeUndefined()
})

test("CORE-017: a set opens in the Explorer of its case", () => {
  const set = setFrom(
    { from: "type", type: "Company", saved: "", ids: [] },
    CASE,
    undefined
  )!
  expect(explorerSearch(set, CASE, { view: "map" })).toEqual({
    where: [{ type: { is: ["Company"], exact: true } }],
    view: "map",
  })
  expect(explorerSearch({ saved: "s1" }, CASE)).toEqual({
    where: [{ in: { saved: "s1" } }],
  })
})

test("CORE-017: a part of the map is what the API takes", () => {
  expect(viewOf([10, 50, 11, 51])).toEqual([10, 50, 11, 51])
  // Over the date line, and more than once round the world.
  expect(viewOf([170, -10, 190, 10])).toEqual([170, -10, -170, 10])
  expect(viewOf([-200, -80, 200, 80])).toBeNull()
})
