import * as React from "react"

import type {
  CandidateView,
  ClueView,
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
import { cn } from "@/lib/utils"
import { OpenedFrames } from "./frames"
import {
  boxToPercent,
  candidateName,
  centreOf,
  evidenceUrl,
  formatLatLon,
  framesOf,
  videoFrames,
} from "./model"
import { inputClass } from "./parts"
import { NO_BOX, Picture, readRegion, RegionFields } from "./picture"
import {
  NoReferences,
  readAccuracy,
  ReferenceGrid,
  useConfirmLocation,
  useReferences,
} from "./references"

// GEO-012, 13 §7.1: confirming a location. The operator marks what they compared, picks the picture
// they compared it with, and the server stores both, a side-by-side, the whole trail and a manifest
// that names them all. The graph's `HdGeolocation` cites that manifest. This dialog is for a place
// without clues; one that has clues is confirmed on the check screen (check-page.tsx, UI-008).

export function ConfirmLocationDialog({
  onClose,
  onConfirmed = onClose,
  investigation: inv,
  candidate,
  clues,
  steps,
  toolName,
  initialReference = null,
}: {
  onClose: () => void
  /** Runs once the location is confirmed; without it the dialog only closes. */
  onConfirmed?: () => void
  investigation: InvestigationView
  candidate: CandidateView
  clues: ClueView[]
  steps: StepView[]
  toolName: (id: string) => string
  /** The picture it was already being compared with. */
  initialReference?: string | null
}) {
  const caseId = inv.case_id
  const isVideo = inv.subject_kind === "video"
  /** Of a video, the frame that is compared. */
  const [frame, setFrame] = React.useState<string | null>(null)
  const picture = isVideo ? frame : inv.subject_sha256
  const [accuracy, setAccuracy] = React.useState(
    candidate.radius_m ? String(candidate.radius_m) : ""
  )
  const [note, setNote] = React.useState("")
  const [subjectRegion, setSubjectRegion] = React.useState(NO_BOX)
  const [reference, setReference] = React.useState(initialReference)
  const [referenceRegion, setReferenceRegion] = React.useState(NO_BOX)

  const { evidence, choices } = useReferences(inv, steps, toolName)
  const usable = framesOf(evidence.data ?? [], inv.subject_sha256)
  const frames = isVideo
    ? videoFrames(inv.subject_sha256, steps, clues).filter((f) =>
        usable.has(f.sha256)
      )
    : []
  const confirm = useConfirmLocation(inv, onConfirmed)

  const { value, invalid: badAccuracy } = readAccuracy(accuracy)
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
            <h3 className="text-base font-medium">Your picture</h3>
            {isVideo ? (
              <p className="text-sm text-muted-foreground">
                {frames.length
                  ? "Pick the frame that shows the place. Without one, the bundle has no crop and no side-by-side."
                  : evidence.isPending
                    ? "Loading the video's frames…"
                    : "There is no opened frame of this video to compare, so the bundle has no crop and no side-by-side."}
              </p>
            ) : null}
            {frames.length ? (
              <OpenedFrames
                caseId={caseId}
                frames={frames}
                selected={frame}
                onSelect={(f) => {
                  setFrame(f?.sha256 ?? null)
                  setSubjectRegion(NO_BOX)
                }}
              />
            ) : null}
            {picture ? (
              <>
                <p className="text-sm text-muted-foreground">
                  Drag over the part that shows the place, or leave it for the
                  whole picture.
                </p>
                <Picture
                  src={evidenceUrl(picture, caseId)}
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
            ) : null}
          </section>
          <section
            aria-label="Compared with"
            className="flex min-w-0 flex-col gap-2"
          >
            <h3 className="text-base font-medium">Compared with</h3>
            {picked ? (
              <>
                <p className="flex items-center gap-2 text-sm text-muted-foreground">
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
                <p className="text-sm text-muted-foreground">
                  Pick the picture that shows the same place. Without one, the
                  bundle has no side-by-side.
                </p>
                <ReferenceGrid
                  caseId={caseId}
                  pictures={choices.map((c) => ({ ...c, name: c.from }))}
                  onPick={setReference}
                  className="max-h-80"
                />
              </>
            ) : (
              <NoReferences evidence={evidence} />
            )}
          </section>
        </div>

        <div className="grid gap-3 sm:grid-cols-[14rem_1fr]">
          <label className="flex flex-col gap-1 text-base font-medium">
            Accuracy in metres (optional)
            <input
              inputMode="decimal"
              value={accuracy}
              onChange={(e) => setAccuracy(e.target.value)}
              placeholder="How far off it could be"
              className={cn(inputClass, "font-mono tabular-nums")}
            />
          </label>
          <label className="flex flex-col gap-1 text-base font-medium">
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
          <p role="alert" className="text-base text-destructive">
            The accuracy is a number of metres above zero.
          </p>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            Cancel
          </Button>
          <Button
            disabled={bad || confirm.isPending}
            onClick={() =>
              confirm.mutate({
                path: { candidate_id: candidate.id },
                body: {
                  accuracy_m: value,
                  ...(frame ? { subject_frame_sha256: frame } : {}),
                  subject_box: picture ? subject.box : null,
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
