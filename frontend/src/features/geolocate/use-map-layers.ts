import * as React from "react"
import { useQueries, useQuery } from "@tanstack/react-query"

import {
  getSpaceQueryKey,
  jobResultsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import { getSpace } from "@/api/gen/sdk.gen"
import type { ResultOut, StepView } from "@/api/gen/types.gen"
import { readPreference, writePreference } from "@/lib/preferences"
import {
  LAYERS,
  layerSources,
  withResults,
  type LayerId,
  type LayerSource,
} from "./layers"

const PREF = "geolocate.layers-off"

/** Which layers are switched on; remembered per browser as the ones switched off. */
export function useLayerSwitches(): [
  ReadonlySet<LayerId>,
  (layer: LayerId) => void,
] {
  const [off, setOff] = React.useState<ReadonlySet<string>>(
    () => new Set((readPreference(PREF) ?? "").split(",").filter(Boolean))
  )
  const on = React.useMemo(
    () => new Set(LAYERS.filter((l) => !off.has(l))),
    [off]
  )
  const toggle = (layer: LayerId) => {
    const next = new Set(off)
    if (!next.delete(layer)) next.add(layer)
    setOff(next)
    writePreference(PREF, [...next].join(","))
  }
  return [on, toggle]
}

/** Cut results read whole at once at most; older searches keep the trail's extract. */
const MAX_JOBS = 12

const dataOf = (results: { data?: ResultOut[] }[]) => results.map((r) => r.data)

/**
 * The tool layers' data (13 §8): the results the trail holds, with those it had to cut read from
 * their jobs, and the candidate space. The space is read again when a solver pass changed it.
 */
export function useMapLayers(
  investigationId: string,
  steps: StepView[],
  digest: string | undefined,
  constrained: boolean,
  on: ReadonlySet<LayerId>
): { sources: LayerSource[]; space: unknown } {
  const base = React.useMemo(() => layerSources(steps), [steps])
  const cut = React.useMemo(
    () =>
      base
        .filter((s) => s.cut && s.jobId && on.has(s.layer))
        .slice(0, MAX_JOBS),
    [base, on]
  )
  const whole = useQueries({
    queries: cut.map((s) => ({
      ...jobResultsOptions({ path: { job_id: s.jobId! } }),
      // A finished job's results don't change.
      staleTime: Infinity,
    })),
    combine: dataOf,
  })
  const sources = React.useMemo(() => {
    const byCall = new Map(cut.map((s, i) => [s.callId, whole[i]]))
    return base.map((s) => withResults(s, byCall.get(s.callId)))
  }, [base, cut, whole])
  const path = { investigation_id: investigationId }
  const space = useQuery({
    queryKey: [...getSpaceQueryKey({ path }), digest ?? ""],
    queryFn: async ({ signal }) =>
      (await getSpace({ path, signal, throwOnError: true })).data,
    enabled: constrained && on.has("space"),
    placeholderData: (previous) => previous,
  })
  return {
    sources,
    space: constrained ? (space.data?.geometry ?? null) : null,
  }
}
