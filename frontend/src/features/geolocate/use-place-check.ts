import * as React from "react"
import { useQueryClient } from "@tanstack/react-query"

import { NOTHING_CHECKED, type PlaceCheck } from "./check"

/**
 * What the operator marked on one place, and a way to change it that returns the new state. A copy
 * is kept in the query cache: leaving the screen keeps it, signing out or reloading the page drops
 * it, and nothing of a case is written to the browser's storage. V4b keeps the marks on the server
 * instead. Mount once per candidate (`key`).
 */
export function usePlaceCheck(candidateId: string) {
  const queryClient = useQueryClient()
  const key = ["geolocate-check", candidateId]
  const read = () =>
    queryClient.getQueryData<PlaceCheck>(key) ?? NOTHING_CHECKED
  const [place, setPlace] = React.useState(read)
  // From the cache, not from `place`: two quick keys come before the next render.
  const change = (next: (place: PlaceCheck) => PlaceCheck): PlaceCheck => {
    const changed = next(read())
    queryClient.setQueryDefaults(key, { gcTime: Infinity })
    queryClient.setQueryData(key, changed)
    setPlace(changed)
    return changed
  }
  return [place, change] as const
}
