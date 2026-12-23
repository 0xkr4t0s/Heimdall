import { useMutation, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { MapPinIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createInvestigationMutation,
  listInvestigationsOptions,
  listInvestigationsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"

export function canGeolocate(mime: string): boolean {
  return mime.startsWith("image/") || mime.startsWith("video/")
}

/**
 * UI-006 entry point (13 §11): opens the geolocation investigation on an image, keyframe or video.
 * An investigation still in progress on the same item is reopened; otherwise a new one starts.
 */
export function GeolocateButton({
  caseId,
  sha256,
  iconOnly = false,
  label = "Geolocate",
  of,
}: {
  caseId: string
  sha256: string
  /** A small icon button, for a frame in a strip. */
  iconOnly?: boolean
  /** The accessible name; say which frame when there are several. */
  label?: string
  /** What `label` starts, for a row that already says it. */
  of?: string
}) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const create = useMutation(createInvestigationMutation())
  const open = useMutation({
    mutationFn: async () => {
      const existing = await queryClient.fetchQuery({
        ...listInvestigationsOptions({
          path: { case_id: caseId },
          query: { subject_sha256: sha256 },
        }),
        staleTime: 0,
      })
      const current = existing.items.find((i) => i.status !== "closed")
      if (current) return current
      return create.mutateAsync({
        path: { case_id: caseId },
        body: { subject_sha256: sha256 },
      })
    },
    onSuccess: (inv) => {
      void queryClient.invalidateQueries({
        queryKey: listInvestigationsQueryKey({ path: { case_id: caseId } }),
      })
      void navigate({
        to: "/cases/$caseId/geolocate/$investigationId",
        params: { caseId, investigationId: inv.id },
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })

  return (
    <Button
      variant={iconOnly ? "ghost" : "outline"}
      size={iconOnly ? "icon-sm" : "sm"}
      aria-label={iconOnly ? label : of && `${label}: ${of}`}
      title={iconOnly ? "Geolocate" : undefined}
      disabled={open.isPending}
      onClick={() => open.mutate()}
    >
      {open.isPending ? <Spinner /> : <MapPinIcon />}
      {iconOnly ? null : label}
    </Button>
  )
}
