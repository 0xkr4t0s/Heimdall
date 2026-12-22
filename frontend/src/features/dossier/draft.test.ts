import { afterEach, expect, test, vi } from "vitest"

import { putAtEnd } from "./add-to-dossier"
import { Draft, openDraft } from "./draft"
import type { Block } from "./model"
import { makeDossier, refusal, serveDossier } from "./testing"

const text = (id: string, words: string): Block => ({
  id,
  kind: "text",
  text: words,
})
const open: Draft[] = []
function start(blocks: Block[] = [text("a", "One")]) {
  const state = serveDossier(makeDossier({ blocks }))
  const draft = new Draft(state.dossier, () => {})
  open.push(draft)
  return { state, draft }
}
const write = (draft: Draft, words: string, delay = 0) =>
  draft.change((doc) => ({ ...doc, blocks: [text("a", words)] }), delay)

afterEach(() => open.splice(0).forEach((d) => d.drop()))

test("CORE-017: typing is one save, with the revision it was made from", async () => {
  const { state, draft } = start()
  for (const words of ["O", "On", "One two"]) write(draft, words, 30)
  expect(draft.get().status).toBe("changed")
  await vi.waitFor(() => expect(draft.get().status).toBe("saved"))
  expect(state.saves).toEqual([
    { revision: 1, title: "Who owns the ship", blocks: [text("a", "One two")] },
  ])
  // What is written while a save is on its way goes with the next one.
  write(draft, "Three")
  const saving = draft.flush()
  write(draft, "Four")
  expect(await saving).toBe(true)
  expect(state.dossier.blocks).toEqual([text("a", "Four")])
  expect(state.saves.map((s) => s.revision)).toEqual([1, 2, 3])
})

test("CORE-017: a page that is left still saves its last change", async () => {
  const { state, draft } = start()
  const leave = draft.subscribe(() => {})
  write(draft, "Last words", 60_000)
  leave()
  await vi.waitFor(() => expect(state.saves).toHaveLength(1))
  await vi.waitFor(() => expect(openDraft(draft.id)).toBeUndefined())
})

test("CORE-017: a title needs words; until it has some the last one stays", async () => {
  const { state, draft } = start()
  draft.change((doc) => ({ ...doc, title: "  " }))
  await draft.flush()
  expect(state.dossier.title).toBe("Who owns the ship")
  expect(draft.get().doc.title).toBe("  ")
})

test("CORE-017: a block the API refuses is named, until it is changed", async () => {
  const { state, draft } = start()
  state.refuse = refusal(0, "there is no such entity")
  write(draft, "x")
  expect(await draft.flush()).toBe(false)
  expect(draft.get()).toMatchObject({
    status: "refused",
    problems: { a: "there is no such entity" },
  })
  write(draft, "y")
  expect(draft.get().problems).toEqual({})
  expect(await draft.flush()).toBe(true)
})

test.each(["mine", "theirs"] as const)(
  "CORE-017: saved elsewhere in between, the operator keeps %s",
  async (keep) => {
    const { state, draft } = start()
    state.dossier = {
      ...state.dossier,
      revision: 5,
      blocks: [text("a", "Theirs")],
    }
    write(draft, "Mine")
    expect(await draft.flush()).toBe(false)
    expect(draft.get().status).toBe("behind")
    // Nothing is sent over the other one by itself.
    write(draft, "Mine, more")
    expect(await draft.flush()).toBe(false)
    expect(state.saves).toHaveLength(1)

    await draft.catchUp(keep)
    const words = keep === "mine" ? "Mine, more" : "Theirs"
    expect(draft.get()).toMatchObject({
      status: "saved",
      doc: { blocks: [text("a", words)] },
    })
    expect(state.dossier.blocks).toEqual([text("a", words)])
  }
)

test("CORE-017: without an answer the change stays and is sent again", async () => {
  const { state, draft } = start()
  state.refuse = Response.json({ title: "Down", status: 503 }, { status: 503 })
  write(draft, "Kept")
  expect(await draft.flush()).toBe(false)
  expect(draft.get().status).toBe("failed")
  expect(draft.get().doc.blocks).toEqual([text("a", "Kept")])
  expect(await draft.flush()).toBe(true)
  expect(state.dossier.blocks).toEqual([text("a", "Kept")])
})

test("CORE-017: one that was left unsaved is let go once a later try saves it", async () => {
  const { state, draft } = start()
  const leave = draft.subscribe(() => {})
  state.refuse = Response.json({ title: "Down", status: 503 }, { status: 503 })
  write(draft, "Kept")
  leave()
  await vi.waitFor(() => expect(draft.get().status).toBe("failed"))
  expect(openDraft(draft.id)).toBe(draft)
  expect(await draft.flush()).toBe(true)
  expect(openDraft(draft.id)).toBeUndefined()
})

test("CORE-017: a block from another screen goes in once, however often it is tried", async () => {
  const { state, draft } = start()
  const block: Block = { id: "b", kind: "entity", entity: "e1" }
  // Before it is put in, what is there already has to be saved.
  state.refuse = refusal(0, "too long")
  write(draft, "Mine")
  await expect(putAtEnd(draft.id, block)).rejects.toThrow("couldn't be saved")
  expect(draft.get().doc.blocks).toEqual([text("a", "Mine")])
  // The block itself is refused: it is taken out again.
  await draft.flush()
  draft.subscribe(() => {})
  state.refuse = refusal(1, "there is no such entity")
  await expect(putAtEnd(draft.id, block)).rejects.toThrow("couldn't be saved")
  expect(draft.get().doc.blocks).toEqual([text("a", "Mine")])
  await putAtEnd(draft.id, { ...block, id: "c" })
  expect(state.dossier.blocks).toEqual([
    text("a", "Mine"),
    { ...block, id: "c" },
  ])
})
