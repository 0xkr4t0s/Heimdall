import type {
  EvidenceEntryOut,
  EvidenceGroupOut,
  ListEvidenceGroupsData,
} from "@/api/gen/types.gen"
import { shortHash } from "@/lib/format"
import { timecode } from "@/features/search/model"

// What the Evidence tab shows and what its address holds (UI-010). Pure, unit-tested.

export type EvidenceKind = EvidenceEntryOut["kind"]
export type EvidenceOrigin = NonNullable<
  NonNullable<NonNullable<ListEvidenceGroupsData["query"]>["origin"]>
>[number]
export type EvidenceView = "pictures" | "list"

export type EvidenceSearch = {
  /** The chosen item, also one asked for by link, e.g. from a search result (CORE-007). */
  sha?: string
  q?: string
  kind?: EvidenceKind
  origin?: EvidenceOrigin
  /** Pictures unless it says otherwise. */
  view?: "list"
}

export const KINDS: { value: EvidenceKind; label: string; one: string }[] = [
  { value: "image", label: "Pictures", one: "Picture" },
  { value: "video", label: "Video", one: "Video" },
  { value: "audio", label: "Sound", one: "Sound" },
  { value: "page", label: "Pages", one: "Page" },
  { value: "text", label: "Text", one: "Text" },
  { value: "document", label: "Documents", one: "Document" },
  { value: "other", label: "Other", one: "Data" },
]

export const ORIGINS: { value: EvidenceOrigin; label: string }[] = [
  { value: "upload", label: "Uploaded" },
  { value: "capture", label: "Captured" },
  { value: "download", label: "Downloaded" },
  { value: "api", label: "Answers of tools" },
  { value: "derived", label: "Made from other evidence" },
]

export function readEvidenceSearch(
  search: Record<string, unknown>
): EvidenceSearch {
  const out: EvidenceSearch = {}
  if (typeof search.sha === "string" && /^[0-9a-f]{64}$/.test(search.sha))
    out.sha = search.sha
  // The address turns a search for digits into a number.
  if (typeof search.q === "string" || typeof search.q === "number") {
    const q = String(search.q).trim()
    if (q) out.q = q
  }
  const kind = KINDS.find((k) => k.value === search.kind)
  if (kind) out.kind = kind.value
  const origin = ORIGINS.find((o) => o.value === search.origin)
  if (origin) out.origin = origin.value
  if (search.view === "list") out.view = "list"
  return out
}

/** What the API is asked for: the filters, without what only the screen needs. */
export function filterOf({ q, kind, origin }: EvidenceSearch) {
  return {
    ...(q ? { q } : {}),
    ...(kind ? { kind: [kind] } : {}),
    ...(origin ? { origin: [origin] } : {}),
  }
}

const MADE: Record<string, string> = {
  crop: "Crop",
  ocr: "Text in the picture",
  transcribe: "Transcript",
  metadata: "Metadata",
  content_credentials: "Content Credentials",
  forensics: "Signs of editing",
}

/** What a tile is called: what was made from the original, or the file's own name. */
export function tileName(item: EvidenceEntryOut): string {
  if (item.derived_from_sha256) {
    const { op, timestamp_s: at } = item.transform ?? {}
    if (op === "keyframe" && typeof at === "number")
      return `Frame at ${timecode(at)}`
    if (typeof op === "string" && Object.hasOwn(MADE, op)) return MADE[op]
  }
  return item.original_name ?? shortHash(item.sha256)
}

/** A captured page is known by its address; everything else by its name. */
export function groupName(group: EvidenceGroupOut): string {
  if (group.origin === "capture" && group.source_url)
    return group.source_url.replace(/^https?:\/\//, "").replace(/\/$/, "")
  return group.original_name ?? shortHash(group.id)
}

/** One heading with its tiles. */
export type Section = {
  key: string
  groups: EvidenceGroupOut[]
  items: EvidenceEntryOut[]
}

/**
 * A group is a section. Neighbours that are one file each and came the same way (files uploaded one
 * after the other, the small pictures of one run) share one, or each would take a row.
 */
export function sectionsOf(groups: EvidenceGroupOut[]): Section[] {
  const out: Section[] = []
  for (const group of groups) {
    const last = out.at(-1)
    if (last && isLone(group) && last.groups.every(isLone)) {
      const before = last.groups[0]
      if (
        before.origin === group.origin &&
        before.adapter === group.adapter &&
        before.run_id === group.run_id
      ) {
        last.groups.push(group)
        last.items.push(...group.items)
        continue
      }
    }
    out.push({ key: group.id, groups: [group], items: pictureFirst(group) })
  }
  return out
}

function isLone(group: EvidenceGroupOut): boolean {
  return group.items.length === 1 && !group.source_deleted
}

/** Of a page's files, the screenshot leads. What was made from them stays behind them. */
function pictureFirst(group: EvidenceGroupOut): EvidenceEntryOut[] {
  const rank = (i: EvidenceEntryOut) =>
    i.derived_from_sha256 ? 2 : i.thumbnail ? 0 : 1
  return [...group.items].sort((a, b) => rank(a) - rank(b))
}

/** Tiles a section shows before it is opened. */
export const FOLD = 12

/**
 * The first tiles of a long section, in their order. The chosen item and what the search found are
 * never the ones left out while something else is shown.
 */
export function folded(
  items: EvidenceEntryOut[],
  chosen: string | undefined
): EvidenceEntryOut[] {
  // One more tile takes less room than the button that would show it.
  if (items.length <= FOLD + 1) return items
  const rank = (i: EvidenceEntryOut) =>
    i.sha256 === chosen ? 0 : i.matches ? 1 : 2
  const kept = new Set(
    [...items].sort((a, b) => rank(a) - rank(b)).slice(0, FOLD)
  )
  return items.filter((i) => kept.has(i))
}
