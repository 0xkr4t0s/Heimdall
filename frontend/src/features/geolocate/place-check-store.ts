// The state of one place's check (UI-008, docs/13-geolocation.md §11.3). Marks and regions are kept on
// the server and saved as they are made; the picture on show, the accuracy and the note are not marks
// and stay in this tab until the place is confirmed.
import type { QueryClient } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  listMarksOptions,
  saveMarkMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import { NOTHING_CHECKED, savedCheck, toSave, type PlaceCheck } from "./check"

export type CheckState = {
  place: PlaceCheck
  /** False until the saved marks were read once: nothing can be marked before that. */
  loaded: boolean
  loadError: unknown
  /** How many clues have marks or regions the server doesn't hold yet. */
  unsaved: number
  /** Why the last attempt to save failed; null while saving, and once all is saved. */
  failure: string | null
}

/**
 * Changes are taken at once and saved one clue after the other, always as the clue stands when its
 * turn comes, so quick changes neither get lost nor overtake each other. What couldn't be saved is
 * kept and tried again with the next change, on `save`, and when the screen is opened again.
 */
export class PlaceCheckStore {
  private state: CheckState = {
    place: NOTHING_CHECKED,
    loaded: false,
    loadError: null,
    unsaved: 0,
    failure: null,
  }
  private readonly listeners = new Set<() => void>()
  /** Clues to save, each with the number of its last change. */
  private readonly dirty = new Map<string, number>()
  private changes = 0
  private saving = false
  private readonly queryClient: QueryClient
  private readonly candidateId: string

  constructor(queryClient: QueryClient, candidateId: string) {
    this.queryClient = queryClient
    this.candidateId = candidateId
  }

  readonly get = () => this.state

  readonly subscribe = (listener: () => void) => {
    this.listeners.add(listener)
    return () => void this.listeners.delete(listener)
  }

  private set(change: Partial<CheckState>) {
    this.state = { ...this.state, ...change, unsaved: this.dirty.size }
    for (const listener of this.listeners) listener()
  }

  /** Reads the saved marks. Changes made here that aren't saved yet win over what is read. */
  readonly load = async () => {
    const before = this.changes
    const clean = this.dirty.size === 0
    try {
      const { items } = await this.queryClient.fetchQuery({
        ...listMarksOptions({ path: { candidate_id: this.candidateId } }),
        staleTime: 0,
      })
      const current = clean && this.changes === before
      this.set({
        loaded: true,
        loadError: null,
        ...(current ? { place: savedCheck(this.state.place, items) } : {}),
      })
    } catch (error) {
      this.set({ loadError: error })
    }
    void this.save()
  }

  /** Changes the check; `clueId` names the clue whose mark or regions have to be saved. */
  readonly change = (
    next: (place: PlaceCheck) => PlaceCheck,
    clueId?: string
  ): PlaceCheck => {
    const place = next(this.state.place)
    if (clueId) this.dirty.set(clueId, ++this.changes)
    this.set({ place })
    if (clueId) void this.save()
    return place
  }

  readonly save = async () => {
    if (this.saving || !this.dirty.size) return
    this.saving = true
    this.set({ failure: null })
    const failed = new Map<string, number>()
    let failure: string | null = null
    const next = () =>
      [...this.dirty].find(([id, change]) => failed.get(id) !== change)
    for (let turn = next(); turn; turn = next()) {
      const [clueId, change] = turn
      try {
        await this.queryClient
          .getMutationCache()
          .build(this.queryClient, {
            ...saveMarkMutation(),
            // Offline is a failure to show, not something to wait out in silence.
            networkMode: "always",
          })
          .execute({
            path: { candidate_id: this.candidateId, clue_id: clueId },
            body: toSave(this.state.place, clueId),
          })
        if (this.dirty.get(clueId) === change) this.dirty.delete(clueId)
        this.set({})
      } catch (error) {
        failed.set(clueId, change)
        failure = errorMessage(error)
      }
    }
    this.saving = false
    this.set({ failure })
  }
}

/** The one store of a place, kept in the query cache: signing out drops it with the rest. */
export function placeCheckStore(
  queryClient: QueryClient,
  candidateId: string
): PlaceCheckStore {
  const key = ["geolocate-check", candidateId]
  const found = queryClient.getQueryData<PlaceCheckStore>(key)
  if (found) return found
  const store = new PlaceCheckStore(queryClient, candidateId)
  queryClient.setQueryDefaults(key, { gcTime: Infinity })
  queryClient.setQueryData(key, store)
  return store
}
