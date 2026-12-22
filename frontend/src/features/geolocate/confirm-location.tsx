import * as React from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { ApiError, errorMessage } from "@/api/errors"
import {
  confirmCandidateMutation,
  confirmWithBundleMutation,
  listEvidenceQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { listEvidence } from "@/api/gen/sdk.gen"
import type {
  CandidateView,
  EvidenceOut,
  InvestigationView,
  StepView,
} from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { cn } from "@/lib/utils"
import {
  boxToPercent,
  candidateName,
  centreOf,
  evidenceUrl,
  formatLatLon,
  sameSource,
  toolPictures,
  type ReferencePicture,
} from "./model"
import { inputClass, useGeointMutation } from "./parts"
import { NO_BOX, Picture, readRegion, RegionFields } from "./picture"

// GEO-012, 13 §7.1: confirming a location. The operator marks what they compared, picks the picture
// they compared it with, and the server stores both, a side-by-side, the whole trail and a manifest
// that names them all. The graph's `HdGeolocation` cites that manifest.

const PART_NAME: Record<string, string> = {
  subject_crop: "the marked region",
  reference: "the reference",
  side_by_side: "the side-by-side",
}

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

/** What the picture can be compared with: the tools' pictures first, then the case's other images.
 * Never the subject itself or a file made from it. */
export function referenceChoices(
  tools: ReferencePicture[],
  evidence: EvidenceOut[],
  subject: string,
  sourceTitle: (source: string) => string
): ReferencePicture[] {
  const same = sameSource(evidence, subject)
  const offered = tools.filter((t) => !same.has(t.sha256))
  const seen = new Set([...same, ...offered.map((t) => t.sha256)])
  const others = evidence.flatMap((e) => {
    const made = (e.transform as { tool?: unknown } | null)?.tool
    // Parts of an earlier bundle are not something a place can be checked against.
    if (
      seen.has(e.sha256) ||
      !e.mime.startsWith("image/") ||
      made === "heimdall-geoint"
    )
      return []
    seen.add(e.sha256)
    return [
      {
        sha256: e.sha256,
        mime: e.mime,
        from:
          e.original_name ||
          (e.adapter ? sourceTitle(e.adapter) : "Case evidence"),
      },
    ]
  })
  return [...offered, ...others]
}

export function ConfirmLocationDialog({
  onClose,
  investigation: inv,
  candidate,
  steps,
  toolName,
}: {
  onClose: () => void
  investigation: InvestigationView
  candidate: CandidateView
  steps: StepView[]
  toolName: (id: string) => string
}) {
  const queryClient = useQueryClient()
  const caseId = inv.case_id
  const isVideo = inv.subject_kind === "video"
  const [accuracy, setAccuracy] = React.useState(
    candidate.radius_m ? String(candidate.radius_m) : ""
  )
  const [note, setNote] = React.useState("")
  const [subjectRegion, setSubjectRegion] = React.useState(NO_BOX)
  const [reference, setReference] = React.useState<string | null>(null)
  const [referenceRegion, setReferenceRegion] = React.useState(NO_BOX)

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

  const done = () => {
    void queryClient.invalidateQueries({
      queryKey: listEvidenceQueryKey({ path: { case_id: caseId } }),
    })
    onClose()
  }
  const confirm = useGeointMutation(
    inv.id,
    confirmWithBundleMutation(),
    ({ bundle }) => {
      const missing = bundle.left_out.map(
        (l) => `Without ${PART_NAME[l.role] ?? l.role}: ${l.why}.`
      )
      toast.success("Location confirmed, verification bundle saved", {
        description: missing.length ? missing.join(" ") : undefined,
      })
      done()
    }
  )
  const plain = useGeointMutation(inv.id, confirmCandidateMutation(), done)
  // The Python API has no bundle route, and its 404 isn't about the candidate.
  const noBundles =
    confirm.error instanceof ApiError &&
    (confirm.error as ApiError).status === 404 &&
    /^not found$/i.test((confirm.error as ApiError).message)

  const value = accuracy.trim() === "" ? null : Number(accuracy)
  const badAccuracy =
    value !== null && (!Number.isFinite(value) || value <= 0 || value > 5e6)
  const subject = readRegion(subjectRegion)
  const ref = readRegion(referenceRegion)
  const bad =
    badAccuracy || subject.invalid || (reference !== null && ref.invalid)
  const centre = centreOf(candidate.geom)
  const picked = choices.find((c) => c.sha256 === reference)

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-4xl">
        <DialogHeader>
          <DialogTitle>Confirm this location?</DialogTitle>
          <DialogDescription>
            {candidateName(candidate)}
            {centre && candidate.label ? ` (${formatLatLon(centre)})` : ""} is
            saved to the case graph as the location of this{" "}
            {isVideo ? "video" : "picture"}, with you as the source. What you
            compared, and the whole trail, are kept with it as evidence. An
            investigation holds one confirmed location.
          </DialogDescription>
        </DialogHeader>

        <div className="grid gap-4 md:grid-cols-2">
          <section
            aria-label="Your picture"
            className="flex min-w-0 flex-col gap-2"
          >
            <h3 className="text-sm font-medium">Your picture</h3>
            {isVideo ? (
              <p className="text-[13px] text-muted-foreground">
                A video has no single picture to mark, so the bundle has no crop
                and no side-by-side.
              </p>
            ) : (
              <>
                <p className="text-[13px] text-muted-foreground">
                  Drag over the part that shows the place, or leave it for the
                  whole picture.
                </p>
                <Picture
                  src={evidenceUrl(inv.subject_sha256, caseId)}
                  testId="compare-subject"
                  draftBox={subject.box}
                  onDraw={(box) => setSubjectRegion(boxToPercent(box))}
                  className="max-h-64"
                />
                <Region
                  name="Region of your picture"
                  percent={subjectRegion}
                  onPercent={setSubjectRegion}
                  invalid={subject.invalid}
                />
              </>
            )}
          </section>
          <section
            aria-label="Compared with"
            className="flex min-w-0 flex-col gap-2"
          >
            <h3 className="text-sm font-medium">Compared with</h3>
            {picked ? (
              <>
                <p className="flex items-center gap-2 text-[13px] text-muted-foreground">
                  <span className="min-w-0 flex-1 truncate">{picked.from}</span>
                  <Button
                    size="xs"
                    variant="outline"
                    onClick={() => {
                      setReference(null)
                      setReferenceRegion(NO_BOX)
                    }}
                  >
                    Pick another
                  </Button>
                </p>
                <Picture
                  src={evidenceUrl(picked.sha256, caseId)}
                  alt={`Reference: ${picked.from}`}
                  testId="compare-reference"
                  draftBox={ref.box}
                  onDraw={(box) => setReferenceRegion(boxToPercent(box))}
                  className="max-h-64"
                />
                <Region
                  name="Region of the reference"
                  percent={referenceRegion}
                  onPercent={setReferenceRegion}
                  invalid={ref.invalid}
                />
              </>
            ) : choices.length ? (
              <>
                <p className="text-[13px] text-muted-foreground">
                  Pick the picture that shows the same place. Without one, the
                  bundle has no side-by-side.
                </p>
                <ul
                  aria-label="Reference pictures"
                  className="grid max-h-80 grid-cols-3 gap-2 overflow-y-auto p-0.5"
                >
                  {choices.map((c) => (
                    <li key={c.sha256}>
                      <button
                        type="button"
                        onClick={() => setReference(c.sha256)}
                        className="flex w-full flex-col gap-1 rounded-lg border bg-card p-1.5 text-left hover:border-primary"
                      >
                        <img
                          src={evidenceUrl(c.sha256, caseId)}
                          alt=""
                          loading="lazy"
                          className="h-20 w-full rounded-md bg-media object-contain"
                        />
                        <span className="w-full truncate text-xs">
                          {c.from}
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              </>
            ) : evidence.isError ? (
              <p role="alert" className="text-[13px] text-destructive">
                The case's pictures couldn't be read:{" "}
                {errorMessage(evidence.error)}{" "}
                <Button
                  size="xs"
                  variant="outline"
                  onClick={() => void evidence.refetch()}
                >
                  Try again
                </Button>
              </p>
            ) : (
              <p className="text-[13px] text-muted-foreground">
                {evidence.isPending
                  ? "Loading the case's pictures…"
                  : "The case has no other picture yet. Upload one in Evidence, or let the agent fetch a street view, to keep a side-by-side."}
              </p>
            )}
          </section>
        </div>

        <div className="grid gap-3 sm:grid-cols-[14rem_1fr]">
          <label className="flex flex-col gap-1 text-sm font-medium">
            Accuracy in metres (optional)
            <input
              inputMode="decimal"
              value={accuracy}
              onChange={(e) => setAccuracy(e.target.value)}
              placeholder="How far off it could be"
              className={cn(inputClass, "font-mono tabular-nums")}
            />
          </label>
          <label className="flex flex-col gap-1 text-sm font-medium">
            What matches (optional)
            <textarea
              rows={2}
              value={note}
              maxLength={2000}
              onChange={(e) => setNote(e.target.value)}
              placeholder="Same roofline and lamp posts, church behind on the left"
              className={cn(inputClass, "h-auto py-1.5")}
            />
          </label>
        </div>
        {badAccuracy ? (
          <p role="alert" className="text-sm text-destructive">
            The accuracy is a number of metres above zero.
          </p>
        ) : null}
        {noBundles ? (
          <div
            role="alert"
            className="flex flex-wrap items-center gap-2 rounded-lg border border-warning-border bg-warning-muted p-3 text-[13px]"
          >
            <span className="min-w-60 flex-1">
              This server can't build a verification bundle yet: it still runs
              the older backend. You can confirm the location without one.
            </span>
            <Button
              size="sm"
              variant="outline"
              disabled={plain.isPending}
              onClick={() =>
                plain.mutate({
                  path: { candidate_id: candidate.id },
                  body: { accuracy_m: value },
                })
              }
            >
              Confirm without a bundle
            </Button>
          </div>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            Cancel
          </Button>
          <Button
            disabled={bad || confirm.isPending || plain.isPending}
            onClick={() =>
              confirm.mutate({
                path: { candidate_id: candidate.id },
                body: {
                  accuracy_m: value,
                  subject_box: isVideo ? null : subject.box,
                  reference_sha256: reference,
                  reference_box: reference ? ref.box : null,
                  note: note.trim(),
                },
              })
            }
          >
            {confirm.isPending ? "Saving the bundle…" : "Confirm location"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

/** The region as numbers, folded away: the drag is the usual way in. */
function Region({
  name,
  ...fields
}: {
  name: string
  percent: string[]
  onPercent: (percent: string[]) => void
  invalid: boolean
}) {
  return (
    <details open={fields.invalid || undefined}>
      <summary className="cursor-pointer text-xs text-muted-foreground">
        {name}, as numbers
      </summary>
      <div className="flex flex-col gap-1.5 pt-1.5">
        <RegionFields
          legend={`${name}, in percent of the picture`}
          {...fields}
        />
        {fields.percent.some((v) => v !== "") ? (
          <Button
            size="xs"
            variant="ghost"
            className="self-start"
            onClick={() => fields.onPercent(NO_BOX)}
          >
            Use the whole picture
          </Button>
        ) : null}
      </div>
    </details>
  )
}
