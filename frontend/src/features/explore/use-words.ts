import * as React from "react"
import { useQuery } from "@tanstack/react-query"

import {
  exploreVocabularyOptions,
  listCasesOptions,
  listSetsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { ExploreTest } from "@/api/gen/types.gen"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { propLabel, schemaLabel } from "@/features/graph/model"
import { namedIds, type Words } from "./model"
import { namesOptions } from "./queries"

/** The model doesn't change while the app runs. */
export function useVocabulary() {
  return useQuery({ ...exploreVocabularyOptions(), staleTime: Infinity })
}

/** Names for everything a query says by id. */
export function useWords(
  where: ExploreTest[] | undefined,
  caseId?: string
): Words {
  const vocabulary = useVocabulary()
  const source = useSourceTitle()
  const props = React.useMemo(
    () => new Map(vocabulary.data?.properties.map((p) => [p.name, p])),
    [vocabulary.data]
  )
  const kind = React.useCallback((p: string) => props.get(p)?.kind, [props])
  const { ids, saved } = React.useMemo(
    () => namedIds(where, kind),
    [where, kind]
  )
  const names = useQuery(namesOptions(ids))
  const cases = useQuery(listCasesOptions())
  const sets = useQuery({
    ...listSetsOptions({ query: caseId ? { case_id: caseId } : {} }),
    enabled: saved.length > 0,
  })
  return {
    prop: (name) => props.get(name)?.label ?? propLabel(name),
    kind,
    source,
    caseTitle: (id) => cases.data?.items.find((c) => c.id === id)?.title,
    entity: (id) => {
      const item = names.data?.find((e) => e.id === id)
      return item && (item.caption || schemaLabel(item.schema))
    },
    set: (id) => {
      const name = sets.data?.items.find((s) => s.id === id)?.name
      return name && `“${name}”`
    },
  }
}
