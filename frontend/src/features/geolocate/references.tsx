import * as React from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  confirmWithBundleMutation,
  listEvidenceQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { listEvidence } from "@/api/gen/sdk.gen"
import type {
  EvidenceOut,
  InvestigationView,
  StepView,
} from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { cn } from "@/lib/utils"
import { referenceChoices } from "./check"
import { evidenceUrl, toolPictures } from "./model"
import { useGeointMutation } from "./parts"

// What a location is compared with, and the request that confirms it: shared by the check screen and
// the confirm dialog (GEO-012, UI-008; docs/13-geolocation.md §7.1).

/** Every evidence item of the case. One page isn't enough: what a picture was made from decides
 * whether it is on offer, and that can be on any page. */
async function allEvidence(caseId: string, signal: AbortSignal) {
  const items: EvidenceOut[] = []
  let cursor: string | null | undefined
  do {
    const { data } = await listEvidence({
      path: { case_id: caseId },
      query: cursor ? { limit: 200, cursor } : { limit: 200 },
      signal,
      throwOnError: true,
    })
    items.push(...data.items)
    cursor = data.next_cursor
  } while (cursor)
  return items
}

/** The case's evidence, and which of its pictures a place can be compared with. */
export function useReferences(
  inv: InvestigationView,
  steps: StepView[],
  toolName: (id: string) => string
) {
  const caseId = inv.case_id
  const sourceTitle = useSourceTitle()
  const evidence = useQuery({
    queryKey: [
      ...listEvidenceQueryKey({ path: { case_id: caseId } }),
      "every page",
    ],
    queryFn: ({ signal }) => allEvidence(caseId, signal),
    // A picture added a moment ago has to be on offer.
    staleTime: 0,
  })
  const choices = React.useMemo(
    () =>
      // Until the evidence is read, nothing says which of the tools' pictures are crops of the subject.
      evidence.data
        ? referenceChoices(
            toolPictures(steps, inv.subject_sha256, toolName),
            evidence.data,
            inv.subject_sha256,
            sourceTitle
          )
        : [],
    [steps, inv.subject_sha256, toolName, evidence.data, sourceTitle]
  )
  return { evidence, choices }
}

/** Why there is nothing to pick from. */
export function NoReferences({
  evidence,
}: {
  evidence: ReturnType<typeof useReferences>["evidence"]
}) {
  if (evidence.isError)
    return (
      <p role="alert" className="text-sm text-destructive">
        The case's pictures couldn't be read: {errorMessage(evidence.error)}{" "}
        <Button
          size="xs"
          variant="outline"
          onClick={() => void evidence.refetch()}
        >
          Try again
        </Button>
      </p>
    )
  return (
    <p className="text-sm text-muted-foreground">
      {evidence.isPending
        ? "Loading the case's pictures…"
        : "The case has no other picture yet. Upload one in Evidence, or let the agent fetch a street view, to keep a side-by-side."}
    </p>
  )
}

export function ReferenceGrid({
  caseId,
  pictures,
  selected = null,
  onPick,
  className,
}: {
  caseId: string
  pictures: { sha256: string; name: string }[]
  selected?: string | null
  onPick: (sha256: string) => void
  className?: string
}) {
  return (
    <ul
      aria-label="Reference pictures"
      className={cn("grid grid-cols-3 gap-2 overflow-y-auto p-0.5", className)}
    >
      {pictures.map((p) => (
        <li key={p.sha256}>
          <button
            type="button"
            aria-pressed={selected === null ? undefined : p.sha256 === selected}
            onClick={() => onPick(p.sha256)}
            className={cn(
              "flex w-full flex-col gap-1 rounded-lg border bg-card p-1.5 text-left hover:border-primary",
              p.sha256 === selected && "border-primary bg-selection"
            )}
          >
            <img
              src={evidenceUrl(p.sha256, caseId)}
              alt=""
              loading="lazy"
              className="h-20 w-full rounded-md bg-media object-contain"
            />
            <span title={p.name} className="w-full truncate text-xs">
              {p.name}
            </span>
          </button>
        </li>
      ))}
    </ul>
  )
}

const PART_NAME: Record<string, string> = {
  subject_crop: "the marked region",
  reference: "the reference",
  side_by_side: "the side-by-side",
}

/** Confirms a candidate with its verification bundle, and says what the bundle has to do without. */
export function useConfirmLocation(inv: InvestigationView, onDone: () => void) {
  const queryClient = useQueryClient()
  return useGeointMutation(
    inv.id,
    confirmWithBundleMutation(),
    ({ bundle }) => {
      const missing = bundle.left_out.map(
        (l) => `Without ${PART_NAME[l.role] ?? l.role}: ${l.why}.`
      )
      toast.success("Location confirmed, verification bundle saved", {
        description: missing.length ? missing.join(" ") : undefined,
      })
      void queryClient.invalidateQueries({
        queryKey: listEvidenceQueryKey({ path: { case_id: inv.case_id } }),
      })
      onDone()
    }
  )
}

/** The accuracy as typed: metres above zero, or nothing. */
export function readAccuracy(text: string): {
  value: number | null
  invalid: boolean
} {
  const value = text.trim() === "" ? null : Number(text)
  return {
    value,
    invalid:
      value !== null && (!Number.isFinite(value) || value <= 0 || value > 5e6),
  }
}
