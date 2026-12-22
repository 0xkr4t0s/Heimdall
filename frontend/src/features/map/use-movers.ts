import * as React from "react"
import {
  keepPreviousData,
  useQueries,
  useQuery,
  type QueryClient,
  type UseQueryResult,
} from "@tanstack/react-query"

import {
  getCollectorOptions,
  getPositionsOptions,
  getTrackOptions,
  listAoisOptions,
  listAoisQueryKey,
  listWatchesOptions,
  listWatchesQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { PositionsOut } from "@/api/gen/types.gen"
import {
  aircraftMover,
  aircraftOf,
  aircraftTrack,
  boxesOf,
  DEFAULT_KEEPING,
  placeAt,
  type Mover,
  type Track,
} from "./movers"
import type { ViewBounds } from "./map-view"
import type { TimeWindow } from "./time-window"

/** Tracks drawn at once; each can hold 20,000 positions. */
export const MAX_TRACKS = 20

/** The collector asks the services about this often, unless it is set otherwise. */
const POLL_MS = 30_000

type Tracks = {
  tracks: Track[]
  /** When the last one came in, by this computer's clock. */
  at: number
  pending: boolean
  error: Error | null
}

// Kept outside the hook: `combine` then gives the same object while nothing changed.
const combineTracks = (results: UseQueryResult<Track>[]): Tracks => ({
  tracks: results.flatMap((r) => (r.data ? [r.data] : [])),
  at: Math.max(0, ...results.map((r) => r.dataUpdatedAt)),
  pending: results.some((r) => r.isPending),
  error: results.find((r) => r.error)?.error ?? null,
})

type Seen = {
  /** The server's clock at the last answer. */
  at: number | null
  movers: Mover[]
  truncated: boolean
  sampled: boolean
  fetching: boolean
  error: Error | null
}

const combineSeen = (results: UseQueryResult<PositionsOut>[]): Seen => ({
  at: results[0]?.data ? Date.parse(results[0].data.at) : null,
  movers: results.flatMap((r) => r.data?.items.map(aircraftMover) ?? []),
  truncated: results.some((r) => r.data?.truncated),
  sampled: results.some((r) => r.data?.sampled),
  fetching: results.some((r) => r.isFetching),
  error: results.find((r) => r.error)?.error ?? null,
})

/**
 * What moves on the case map (GEO-001, GEO-003): the case's areas and watched aircraft, their tracks,
 * and everything the collector heard of in the part of the map that shows, at the slider's moment.
 * Without a window that is now, and the tracks are those of the last 24 hours.
 */
export function useMovers({
  caseId,
  view,
  time,
  selected,
  shown,
}: {
  caseId: string
  view: ViewBounds | null
  time: TimeWindow | null
  /** The map key of what is selected. */
  selected: string | null
  shown: boolean
}) {
  const query = { case_id: caseId }
  const live = time ? undefined : POLL_MS
  const areas = useQuery(listAoisOptions({ query }))
  const watches = useQuery({
    ...listWatchesOptions({ query }),
    refetchInterval: POLL_MS,
  })
  const collector = useQuery({
    ...getCollectorOptions(),
    refetchInterval: POLL_MS,
  })
  const keeping = collector.data?.settings ?? DEFAULT_KEEPING

  const picked = aircraftOf(selected)
  const watched = (watches.data?.items ?? []).flatMap((w) =>
    w.aircraft ? [w.aircraft.icao24] : []
  )
  const ids = [
    ...new Set([...(picked ? [picked] : []), ...watched.slice(0, MAX_TRACKS)]),
  ]
  const window = time
    ? {
        from: new Date(time.from).toISOString(),
        to: new Date(time.to).toISOString(),
      }
    : {}
  const tracks = useQueries({
    queries: ids.map((id) => ({
      ...getTrackOptions({ query: { id, ...window } }),
      select: aircraftTrack,
      refetchInterval: live,
      // A past stretch doesn't change while it is looked at.
      staleTime: time ? 5 * 60_000 : undefined,
    })),
    combine: combineTracks,
  })

  const at = time ? { at: new Date(time.at).toISOString() } : {}
  const seen = useQueries({
    queries: (shown && view ? boxesOf(view) : []).map((bbox) => ({
      ...getPositionsOptions({ query: { bbox, ...at } }),
      refetchInterval: live,
      // Playing asks for hundreds of moments.
      gcTime: 30_000,
      retry: false,
      // Until the next moment is there the last one stays, or the map would flicker.
      placeholderData: keepPreviousData,
    })),
    combine: combineSeen,
  })

  const now = tracks.tracks
  const moment = time?.at ?? seen.at ?? tracks.at
  const movers = React.useMemo(() => {
    // A track knows its aircraft's place without asking, so it wins.
    const own = now.flatMap((t) => placeAt(t, moment, keeping) ?? [])
    const known = new Set(now.map((t) => t.key))
    return [...seen.movers.filter((m) => !known.has(m.key)), ...own]
  }, [now, moment, keeping, seen.movers])

  return {
    areas,
    watches,
    collector,
    keeping,
    tracks: tracks.tracks,
    tracksPending: tracks.pending,
    /** Watched aircraft whose track isn't drawn. */
    leftOut: Math.max(watched.length - MAX_TRACKS, 0),
    movers,
    truncated: seen.truncated,
    sampled: seen.sampled,
    fetching: seen.fetching,
    error: tracks.error ?? seen.error,
  }
}

export type Movers = ReturnType<typeof useMovers>

export function invalidateAreas(queryClient: QueryClient) {
  return queryClient.invalidateQueries({ queryKey: listAoisQueryKey() })
}

export function invalidateWatches(queryClient: QueryClient) {
  return queryClient.invalidateQueries({ queryKey: listWatchesQueryKey() })
}
