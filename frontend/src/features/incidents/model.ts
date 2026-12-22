import type {
  ConfirmedLocation,
  IncidentMedia,
  IncidentOut,
} from "@/api/gen/types.gen"
import { formatDistance } from "@/features/geolocate/model"
import { spanText } from "@/features/timeline/model"
import { shortHash } from "@/lib/format"

// The Incidents tab without React (MV-019): the numbers that tie the map to the timeline, which
// points of the map share a marker, and what the media say together. The rules are docs/03 §8.

export const mediaName = ({ media }: IncidentMedia) =>
  media.name ?? shortHash(media.sha256)

/** A confirmed location on the map, with the number its media item has in the list. */
export type Place = {
  number: number
  sha256: string
  name: string
  location: ConfirmedLocation
}

export function placesOf(media: IncidentMedia[]): Place[] {
  return media.flatMap((m, i) =>
    m.locations.map((location) => ({
      number: i + 1,
      sha256: m.media.sha256,
      name: mediaName(m),
      location,
    }))
  )
}

/**
 * Points closer than `px` to the first point of a group join it, so that their markers don't hide
 * each other: media of one event often come from the same spot. Returns indexes into `points`.
 */
export function groupNear(
  points: { x: number; y: number }[],
  px: number
): number[][] {
  const groups: number[][] = []
  points.forEach((p, i) => {
    const near = groups.find(([first]) => {
      const q = points[first!]!
      return Math.hypot(p.x - q.x, p.y - q.y) < px
    })
    if (near) near.push(i)
    else groups.push([i])
  })
  return groups
}

/** "2", "1, 3", "1, 2 +3". */
export function numbersLabel(numbers: number[]): string {
  const all = [...new Set(numbers)].sort((a, b) => a - b)
  return all.length <= 3
    ? all.join(", ")
    : `${all.slice(0, 2).join(", ")} +${all.length - 2}`
}

/** Whether the media can be from one moment, in a sentence. */
export function togetherText({ media, together }: IncidentOut): string | null {
  if (!together) return null
  const all = media.length === 2 ? "Both" : `All ${media.length}`
  const [first] = together.best
  const last = together.best.at(-1)
  if (first && last) {
    const span = { start: first.start, end: last.end }
    const n = together.best.length
    return `${all} can be from the same moment, ${spanText(span)}${
      n > 1 ? `, in one of ${n} windows` : ""
    }.`
  }
  return together.firm.length > 0
    ? "They can be from the same moment only if a low-trust date is wrong."
    : "They can't all be from the same moment."
}

/** How many have a confirmed location, and how far those are apart. */
export function placesText({ media, spread_m }: IncidentOut): string {
  const located = media.filter((m) => m.locations.length > 0).length
  if (located === 0) return "None has a confirmed location yet."
  const count =
    located === media.length
      ? media.length === 1
        ? "It has a confirmed location"
        : `${media.length === 2 ? "Both" : `All ${located}`} have a confirmed location`
      : `${located} of ${media.length} ${located === 1 ? "has" : "have"} a confirmed location`
  if (spread_m === null) return `${count}.`
  return spread_m < 1
    ? `${count}, at the same spot.`
    : `${count}, up to ${formatDistance(spread_m)} apart.`
}

/** The numbers of the items that can't be from the same moment as this one. */
export function apartText(
  item: IncidentMedia,
  media: IncidentMedia[]
): string | null {
  const numbers = media.flatMap((m, i) =>
    item.apart_from.includes(m.media.sha256) ? [String(i + 1)] : []
  )
  if (numbers.length === 0) return null
  const last = numbers.pop()
  return `Can't be from the same moment as ${
    numbers.length ? `${numbers.join(", ")} or ${last}` : last
  }`
}

/** The event's own dates and places, as whoever wrote the event states them. */
export function statedLines(incident: IncidentOut): string[] {
  const dates = [
    ...incident.date,
    incident.start_date.length && incident.end_date.length
      ? `${incident.start_date.join(" or ")} to ${incident.end_date.join(" or ")}`
      : [
          ...incident.start_date.map((d) => `from ${d}`),
          ...incident.end_date.map((d) => `until ${d}`),
        ].join(", "),
  ].filter(Boolean)
  return [
    dates.length ? `Stated date: ${dates.join("; ")}` : "",
    incident.location.length
      ? `Stated place: ${incident.location.join("; ")}`
      : "",
  ].filter(Boolean)
}
