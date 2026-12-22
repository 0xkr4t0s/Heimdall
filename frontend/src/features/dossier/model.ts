import type {
  DossierBlock,
  DossierLiveBlock,
  ExploreSet,
  ExploreTest,
} from "@/api/gen/types.gen"
import { keyOf, type ExploreSearch } from "@/features/explore/model"

// CORE-017, ADR-0061: a dossier is a list of blocks. A text block holds the operator's words, every
// other one says what it shows and never what that is: the API reads that from the case.

export type Kind = DossierBlock["kind"]
export type LiveKind = DossierLiveBlock["kind"]
/** A block in the editor always has its id: made here, so that a save that is sent twice is one. */
export type Block = DossierBlock & { id: string }
export type BlockOf<K extends Kind> = Extract<Block, { kind: K }>
export type NewBlock = Block extends infer B
  ? B extends Block
    ? Omit<B, "id">
    : never
  : never

export const MAX_BLOCKS = 300
export const MAX_TEXT = 50_000
export const MAX_COLUMNS = 12
export const MAX_ROWS = 200

export const KIND_LABEL: Record<Kind, string> = {
  text: "Text",
  entity: "Entity",
  set: "Table",
  chain: "Connection",
  map: "Map",
  evidence: "Evidence",
  timeline: "Timeline",
}

export const KIND_HELP: Record<LiveKind, string> = {
  entity: "One person, company or place with its values",
  set: "Entities as rows, with the columns you choose",
  chain: "How two things are linked, step by step",
  map: "Entities that have coordinates",
  evidence: "An image or a file of the case",
  timeline: "When images and videos were made",
}

const LETTERS = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"

export function newId(): string {
  const random = crypto.getRandomValues(new Uint8Array(26))
  return Array.from(random, (n) => LETTERS[n % LETTERS.length]).join("")
}

export const withId = (block: NewBlock): Block =>
  ({ ...block, id: newId() }) as Block

/** What a block shows of the case, without what the operator wrote above or under it. */
export function shows(block: Block): string {
  const rest: Record<string, unknown> = { ...block }
  for (const own of ["id", "heading", "caption"]) delete rest[own]
  return keyOf(rest)
}

/** Moves the block at `from` so that it stands before the one now at `to` (or last). */
export function moved(blocks: Block[], from: number, to: number): Block[] {
  if (from < 0 || from >= blocks.length || to === from || to === from + 1)
    return blocks
  const next = blocks.filter((_, n) => n !== from)
  next.splice(to > from ? to - 1 : to, 0, blocks[from])
  return next
}

/**
 * Puts a block into a text, between what stands before `at` and after it. The text keeps its id on
 * the side that has words, and a text follows, so that writing can go on.
 */
export function putInText(
  blocks: Block[],
  textId: string,
  at: number,
  block: Block
): Block[] {
  const n = blocks.findIndex((b) => b.id === textId)
  const text = blocks[n]
  if (text?.kind !== "text") return [...blocks, block]
  const before = text.text.slice(0, at).trimEnd()
  const after = text.text.slice(at).replace(/^\s*\n/, "")
  const parts: Block[] = []
  if (before) parts.push({ ...text, text: before })
  parts.push(block)
  if (after.trim() || n === blocks.length - 1)
    parts.push(
      before ? withId({ kind: "text", text: after }) : { ...text, text: after }
    )
  return [...blocks.slice(0, n), ...parts, ...blocks.slice(n + 1)]
}

// --- "/" ---------------------------------------------------------------------------------------

/** What was typed after a "/" that starts a line and that the caret still stands behind. */
export function slashAt(
  text: string,
  caret: number
): { start: number; words: string } | null {
  const start = text.lastIndexOf("\n", caret - 1) + 1
  const typed = text.slice(start, caret)
  const found = /^\/([a-z ]{0,20})$/i.exec(typed)
  return found ? { start, words: found[1].toLowerCase() } : null
}

// --- the markup of text -------------------------------------------------------------------------

export type Words = { text: string; bold: boolean }[]
export type TextPart =
  | { kind: "heading"; level: 1 | 2 | 3; words: Words; end: number }
  | { kind: "list"; lines: { words: Words; end: number }[] }
  | { kind: "paragraph"; lines: { words: Words; end: number }[] }

/** `**` in pairs, right around something; the same rule as the report's. */
export function boldParts(line: string): Words {
  const out: Words = []
  const add = (text: string, bold: boolean) => {
    if (!text) return
    const last = out.at(-1)
    if (last?.bold === bold) last.text += text
    else out.push({ text, bold })
  }
  let rest = line
  for (;;) {
    const open = rest.indexOf("**")
    if (open < 0) break
    const close = rest.indexOf("**", open + 2)
    const words = close < 0 ? "" : rest.slice(open + 2, close)
    if (words && words.trim() === words) {
      add(rest.slice(0, open), false)
      add(words, true)
      rest = rest.slice(close + 2)
    } else {
      add(rest.slice(0, open + 2), false)
      rest = rest.slice(open + 2)
    }
  }
  add(rest, false)
  return out
}

/** A text as the report shows it. `end` is where a line ends in what was typed. */
export function parseText(text: string): TextPart[] {
  const out: TextPart[] = []
  let open: "list" | "paragraph" | null = null
  let end = -1
  for (const raw of text.split("\n")) {
    end += raw.length + 1
    const line = raw.replace(/\r$/, "")
    const heading = /^(#{1,3}) (.*)$/.exec(line)
    const kind = line.startsWith("- ") ? "list" : "paragraph"
    if (heading) {
      open = null
      out.push({
        kind: "heading",
        level: heading[1].length as 1 | 2 | 3,
        words: boldParts(heading[2]),
        end,
      })
    } else if (!line.trim()) open = null
    else {
      const words = boldParts(kind === "list" ? line.slice(2) : line)
      const last = out.at(-1)
      if (open === kind && last?.kind === kind) last.lines.push({ words, end })
      else out.push({ kind, lines: [{ words, end }] })
      open = kind
    }
  }
  return out
}

// --- to other screens ---------------------------------------------------------------------------

/** The Explorer of a case, showing this set. */
export function explorerSearch(
  set: ExploreSet,
  caseId: string,
  more: Pick<ExploreSearch, "columns" | "sort" | "view"> = {}
): ExploreSearch {
  const own = keyOf({ case: [caseId] })
  let where: ExploreTest[] = [{ in: set }]
  let of: "links" | undefined
  if ("find" in set) {
    where = (set.find.where ?? []).filter((t) => keyOf(t) !== own)
    if (set.find.of === "links") of = "links"
  }
  return {
    ...(where.length ? { where } : {}),
    ...(of ? { of } : {}),
    ...more,
  }
}

/** A map's edges as a view, or none when it shows the whole world. */
export function viewOf(
  bounds: [number, number, number, number]
): [number, number, number, number] | null {
  const [west, south, east, north] = bounds
  if (![west, south, east, north].every(Number.isFinite)) return null
  if (east - west >= 360) return null
  const lon = (x: number) =>
    Math.round((((((x + 180) % 360) + 360) % 360) - 180) * 1e5) / 1e5
  const lat = (x: number) =>
    Math.round(Math.min(90, Math.max(-90, x)) * 1e5) / 1e5
  const view: [number, number, number, number] = [
    lon(west),
    lat(south),
    lon(east),
    lat(north),
  ]
  return view[0] === view[2] || view[1] >= view[3] ? null : view
}
