import type {
  EntitySetOut,
  ExploreSet,
  ExploreTest,
  ExploreVocabulary,
} from "@/api/gen/types.gen"
import { keyOf, type ExploreSearch } from "./model"

// GRAPH-012: a search of several steps that can be run again from something else. What it starts
// from are the entities it names; saved with that place open, it asks for them each time.

/** Goes through every set inside `set`, itself included, and puts what `change` gives in its place. */
function mapSets(
  set: ExploreSet,
  change: (set: ExploreSet) => ExploreSet
): ExploreSet {
  const ofTest = (test: ExploreTest): ExploreTest => {
    if ("in" in test) return { in: mapSets(test.in, change) }
    if ("not" in test) return { not: ofTest(test.not) }
    if ("all" in test) return { all: test.all.map(ofTest) }
    if ("any" in test) return { any: test.any.map(ofTest) }
    if ("linked" in test)
      return {
        linked: {
          ...test.linked,
          ...(test.linked.to ? { to: mapSets(test.linked.to, change) } : {}),
          ...(test.linked.link ? { link: test.linked.link.map(ofTest) } : {}),
        },
      }
    return test
  }
  const inside: ExploreSet =
    "find" in set && set.find.where
      ? { find: { ...set.find, where: set.find.where.map(ofTest) } }
      : "run" in set
        ? {
            run: {
              set: mapSets(set.run.set, change),
              from: mapSets(set.run.from, change),
            },
          }
        : set
  return change(inside)
}

/** The lists of entities a search names, which it could start from instead. */
export function namedLists(set: ExploreSet): string[][] {
  const lists = new Map<string, string[]>()
  mapSets(set, (s) => {
    if ("ids" in s && s.ids.length) lists.set(keyOf(s), s.ids)
    return s
  })
  return [...lists.values()]
}

/** The same search with a start still to be chosen in place of `ids`. */
export function withOpenStart(
  set: ExploreSet,
  ids: string[],
  types: string[]
): ExploreSet {
  const named = keyOf({ ids })
  return mapSets(set, (s) =>
    keyOf(s) === named ? { start: types.length ? { is: types } : {} } : s
  )
}

/** Whether a saved search has an open start that an entity of this type can fill. */
export function takesStart(
  saved: EntitySetOut,
  schema: string,
  vocabulary: ExploreVocabulary | undefined
): boolean {
  if (!saved.starts_from) return false
  const kinds = vocabulary?.types.find((t) => t.name === schema)?.kind_of ?? []
  return (
    !saved.starts_from.length ||
    saved.starts_from.some((t) => t === schema || kinds.includes(t))
  )
}

/** The Explorer's address for a saved search run from these entities. It isn't the saved set
 * itself, so it doesn't open as one that could be saved over. */
export const startedFrom = (
  saved: EntitySetOut,
  ids: string[]
): ExploreSearch => ({
  where: [{ in: { run: { set: { saved: saved.id }, from: { ids } } } }],
  ...(saved.columns.length ? { columns: saved.columns } : {}),
  ...(saved.sort.length ? { sort: saved.sort } : {}),
})
