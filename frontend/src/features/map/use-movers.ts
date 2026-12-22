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
  getVesselPositionsOptions,
  getVesselTrackOptions,
  listAoisOptions,
  listAoisQueryKey,
  listWatchesOptions,
  listWatchesQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { PositionsOut, VesselPositionsOut } from "@/api/gen/types.gen"
import {
  aircraftMover,
  aircraftTrack,
  boxesOf,
  DEFAULT_KEEPING,
  idOf,
  placeAt,
  vesselMover,
  vesselTrack,
  watchedId,
  type Keeping,
  type Mover,
  type MoverKind,
  type Track,
} from "./movers"
import type { ViewBounds } from "./map-view"
import type { TimeWindow } from "./time-window"

/** Tracks of one kind drawn at once; each can hold 20,000 positions. */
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

const combineSeen =
  <T extends PositionsOut | VesselPositionsOut>(
    mover: (item: T["items"][number]) => Mover
  ) =>
  (results: UseQueryResult<T>[]): Seen => ({
    at: results[0]?.data ? Date.parse(results[0].data.at) : null,
    movers: results.flatMap((r) => r.data?.items.map(mover) ?? []),
    truncated: results.some((r) => r.data?.truncated),
    sampled: results.some((r) => r.data?.sampled),
    fetching: results.some((r) => r.isFetching),
    error: results.find((r) => r.error)?.error ?? null,
  })
const combineAircraft = combineSeen<PositionsOut>(aircraftMover)
const combineVessels = combineSeen<VesselPositionsOut>(vesselMover)

type Shown = {
  time: TimeWindow | null
  keeping: Keeping
}

/** How a track is asked for. */
const trackOptions = (time: TimeWindow | null) => ({
  refetchInterval: time ? undefined : POLL_MS,
  // A past stretch doesn't change while it is looked at.
  staleTime: time ? 5 * 60_000 : undefined,
})

/** How the ones in view at a moment are asked for. */
const seenOptions = (time: TimeWindow | null) => ({
  refetchInterval: time ? undefined : POLL_MS,
  // Playing asks for hundreds of moments.
  gcTime: 30_000,
  retry: false,
  // Until the next moment is there the last one stays, or the map would flicker.
  placeholderData: keepPreviousData,
})

const windowOf = (time: TimeWindow | null) =>
  time
    ? {
        from: new Date(time.from).toISOString(),
        to: new Date(time.to).toISOString(),
      }
    : {}

const momentOf = (time: TimeWindow | null) =>
  time ? { at: new Date(time.at).toISOString() } : {}

/** The ids whose tracks are drawn: the selected one's, and the first of the watched ones'. */
const tracked = (kind: MoverKind, selected: string | null, ids: string[]) => {
  const picked = idOf(kind, selected)
  return [
    ...new Set([...(picked ? [picked] : []), ...ids.slice(0, MAX_TRACKS)]),
  ]
}

/** The things of one kind at the slider's moment, from their tracks and from what was seen. */
function useOneKind(
  tracks: Tracks,
  seen: Seen,
  watched: string[],
  { time, keeping }: Shown
) {
  const own = tracks.tracks
  const moment = time?.at ?? seen.at ?? tracks.at
  const movers = React.useMemo(() => {
    // A track knows its place without asking, so it wins.
    const known = new Set(own.map((t) => t.key))
    return [
      ...seen.movers.filter((m) => !known.has(m.key)),
      ...own.flatMap((t) => placeAt(t, moment, keeping) ?? []),
    ]
  }, [own, moment, keeping, seen.movers])
  return {
    tracks: own,
    tracksPending: tracks.pending,
    /** Watched ones whose track isn't drawn. */
    leftOut: Math.max(watched.length - MAX_TRACKS, 0),
    movers,
    truncated: seen.truncated,
    sampled: seen.sampled,
    fetching: seen.fetching,
    error: tracks.error ?? seen.error,
  }
}

export type KindMovers = ReturnType<typeof useOneKind>

/**
 * What moves on the case map (GEO-001, GEO-002, GEO-003): the case's areas, its watched aircraft and
 * ships, their tracks, and everything the collector heard of in the part of the map that shows, at
 * the slider's moment. Without a window that is now, and the tracks are those of the last 24 hours.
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
  shown: Record<MoverKind, boolean>
}) {
  const query = { case_id: caseId }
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
  const at = { time, keeping }

  const watched = (kind: MoverKind) =>
    (watches.data?.items ?? []).flatMap((w) =>
      w.kind === kind ? (watchedId(w) ?? []) : []
    )
  const [planes, ships] = [watched("aircraft"), watched("vessel")]
  const boxes = (kind: MoverKind) => (shown[kind] && view ? boxesOf(view) : [])

  const aircraftTracks = useQueries({
    queries: tracked("aircraft", selected, planes).map((id) => ({
      ...getTrackOptions({ query: { id, ...windowOf(time) } }),
      ...trackOptions(time),
      select: aircraftTrack,
    })),
    combine: combineTracks,
  })
  const aircraftSeen = useQueries({
    queries: boxes("aircraft").map((bbox) => ({
      ...getPositionsOptions({ query: { bbox, ...momentOf(time) } }),
      ...seenOptions(time),
    })),
    combine: combineAircraft,
  })
  const vesselTracks = useQueries({
    queries: tracked("vessel", selected, ships).map((mmsi) => ({
      ...getVesselTrackOptions({ query: { mmsi, ...windowOf(time) } }),
      ...trackOptions(time),
      select: vesselTrack,
    })),
    combine: combineTracks,
  })
  const vesselsSeen = useQueries({
    queries: boxes("vessel").map((bbox) => ({
      ...getVesselPositionsOptions({ query: { bbox, ...momentOf(time) } }),
      ...seenOptions(time),
    })),
    combine: combineVessels,
  })

  return {
    areas,
    watches,
    collector,
    keeping,
    aircraft: useOneKind(aircraftTracks, aircraftSeen, planes, at),
    vessel: useOneKind(vesselTracks, vesselsSeen, ships, at),
  }
}

export type Movers = ReturnType<typeof useMovers>

export function invalidateAreas(queryClient: QueryClient) {
  return queryClient.invalidateQueries({ queryKey: listAoisQueryKey() })
}

export function invalidateWatches(queryClient: QueryClient) {
  return queryClient.invalidateQueries({ queryKey: listWatchesQueryKey() })
}
