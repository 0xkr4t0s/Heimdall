import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { getTimelineOptions } from "@/api/gen/@tanstack/react-query.gen"
import { buttonVariants } from "@/components/ui/button"
import type { LngLat } from "@/features/geolocate/model"
import type { Span } from "@/features/map/time-window"
import { cn } from "@/lib/utils"
import { nearbyAt, spansOf } from "./model"

/** "What else was here?" about a place, at the time of `spans` when that is known (GEO-030). */
export function NearbyLink({
  caseId,
  point,
  spans = [],
  km,
  name,
  button = false,
}: {
  caseId: string
  point: LngLat
  spans?: Span[]
  km?: number
  name?: string
  /** In the look of a button instead of a link in a list. */
  button?: boolean
}) {
  return (
    <Link
      to="/cases/$caseId/map/nearby"
      params={{ caseId }}
      search={nearbyAt(point, spans, {
        ...(km ? { km } : {}),
        ...(name ? { name } : {}),
      })}
      className={cn(
        button
          ? buttonVariants({ variant: "outline", size: "sm" })
          : "w-fit text-sm text-accent-foreground hover:underline"
      )}
    >
      What else was here?
    </Link>
  )
}

/** The same about where an image or video was made, at the time the timeline gives for it. */
export function NearbyMediaLink({
  sha256,
  ...link
}: { sha256: string } & Omit<
  React.ComponentProps<typeof NearbyLink>,
  "spans"
>) {
  const timeline = useQuery(
    getTimelineOptions({ path: { case_id: link.caseId } })
  )
  // Without it the page opens all the same and asks for the time.
  const item = timeline.data?.items.find((i) => i.sha256 === sha256)
  return <NearbyLink {...link} spans={spansOf(item?.best.windows ?? [])} />
}
