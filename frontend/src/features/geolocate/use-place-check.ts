import * as React from "react"
import { useQueryClient } from "@tanstack/react-query"

import { placeCheckStore } from "./place-check-store"

/** What the operator marked on one place, read when the screen opens. Mount once per candidate
 * (`key`). `change` returns the new state: two quick keys come before the next render. */
export function usePlaceCheck(candidateId: string) {
  const queryClient = useQueryClient()
  const [store] = React.useState(() =>
    placeCheckStore(queryClient, candidateId)
  )
  React.useEffect(() => void store.load(), [store])
  const state = React.useSyncExternalStore(store.subscribe, store.get)
  return {
    ...state,
    change: store.change,
    save: store.save,
    load: store.load,
  }
}

export type PlaceCheckHandle = ReturnType<typeof usePlaceCheck>
