import type { ExploreSet } from "@/api/gen/types.gen"
import { keyOf, setOf, typeTest } from "@/features/explore/model"

// Which entities a block is about, as its form asks for them.

export type SetChoice = {
  /**
   * All of a type, a saved set, entities chosen one by one, or a search made in the Explorer, which
   * a form can keep but not write. `none`: no set, where a block can do without one.
   */
  from: "type" | "saved" | "chosen" | "search" | "none"
  /** Empty for all types. */
  type: string
  saved: string
  ids: string[]
}

const EMPTY: SetChoice = { from: "type", type: "", saved: "", ids: [] }

export function readChoice(
  set: ExploreSet | undefined,
  caseId: string
): SetChoice {
  if (!set) return { ...EMPTY, from: "none" }
  if ("ids" in set) return { ...EMPTY, from: "chosen", ids: set.ids }
  if ("saved" in set) return { ...EMPTY, from: "saved", saved: set.saved }
  if ("find" in set)
    for (const test of set.find.where ?? []) {
      const type = "type" in test && test.type.is[0]
      if (type && keyOf(typeSet(type, caseId)) === keyOf(set))
        return { ...EMPTY, type }
    }
  return keyOf(typeSet("", caseId)) === keyOf(set)
    ? EMPTY
    : { ...EMPTY, from: "search" }
}

const typeSet = (type: string, caseId: string) =>
  setOf(type ? { where: [typeTest(type)] } : {}, caseId)

/** The set that is chosen, `undefined` while none is. `was` is the search that a block has now. */
export function setFrom(
  choice: SetChoice,
  caseId: string,
  was: ExploreSet | undefined
): ExploreSet | undefined {
  switch (choice.from) {
    case "type":
      return typeSet(choice.type, caseId)
    case "saved":
      return choice.saved ? { saved: choice.saved } : undefined
    case "chosen":
      return choice.ids.length ? { ids: choice.ids } : undefined
    case "search":
      return was
    case "none":
      return undefined
  }
}
