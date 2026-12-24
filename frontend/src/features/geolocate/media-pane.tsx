import * as React from "react"
import { PlusIcon } from "lucide-react"

import {
  addClueMutation,
  decideClueMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { ClueView, InvestigationView, StepView } from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Button } from "@/components/ui/button"
import { timecode } from "@/features/search/model"
import { cn } from "@/lib/utils"
import { OpenedFrames } from "./frames"
import {
  boxFromPercent,
  boxToPercent,
  CLUE_TYPES,
  clueMoment,
  clueName,
  evidenceUrl,
  label,
  markOf,
  SUBJECT_KIND,
  videoFrames,
  type ClueType,
  type VideoFrame,
} from "./model"
import { FromAgent, inputClass, PaneHeader, useGeointMutation } from "./parts"
import { NO_BOX, Picture, readRegion, RegionFields } from "./picture"

// The media pane (13 §11): the subject with its clue boxes, and the clues as a list. Drag over the
// picture to mark a region, or use Add clue and type the region; both end in the same form. A video
// (GEO-019) plays, and its opened frames lie under it: a picked one is the picture to mark, and the
// list shows its clues.

/** The clue being added: its region, as the four percentages in the form (empty: no region), and of a
 * video the frame it is on, which stays the same whatever is shown meanwhile. */
type Draft = { percent: string[]; frame: string | null }

export function MediaPane({
  investigation,
  clues,
  steps,
  selectedClueId,
  onSelectClue,
  readOnly,
}: {
  investigation: InvestigationView
  clues: ClueView[]
  steps: StepView[]
  selectedClueId: string | null
  onSelectClue: (id: string | null) => void
  readOnly: boolean
}) {
  const [draft, setDraft] = React.useState<Draft | null>(null)
  const isVideo = investigation.subject_kind === "video"
  const caseId = investigation.case_id
  const src = evidenceUrl(investigation.subject_sha256, caseId)

  const player = React.useRef<HTMLVideoElement>(null)
  const seek = (atS: number | null) => {
    if (player.current && atS !== null) player.current.currentTime = atS
  }
  const [picked, setPicked] = React.useState<string | null>(null)
  const frames = isVideo
    ? videoFrames(investigation.subject_sha256, steps, clues)
    : []
  const selected = clues.find((c) => c.id === selectedClueId)
  // A selected clue shows where it was read; it may have been selected in another pane.
  const frame = !isVideo ? null : selected ? selected.frame_sha256 : picked
  const filter = picked !== null && frame === picked ? picked : null
  const listed = filter ? clues.filter((c) => c.frame_sha256 === filter) : clues
  const moment = selected ? clueMoment(selected) : null
  React.useEffect(() => {
    if (player.current && moment !== null) player.current.currentTime = moment
  }, [selectedClueId, moment])
  const canMark = !readOnly && (!isVideo || frame !== null)

  return (
    <section aria-label="Media" className="flex min-h-0 flex-1 flex-col">
      <PaneHeader title="Media">
        <span className="text-xs text-muted-foreground">
          {SUBJECT_KIND[investigation.subject_kind] ??
            investigation.subject_kind}
        </span>
        <Button
          size="sm"
          variant="outline"
          disabled={readOnly || draft !== null}
          onClick={() => setDraft({ percent: NO_BOX, frame })}
        >
          <PlusIcon />
          Add clue
        </Button>
      </PaneHeader>
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3">
        {isVideo ? (
          <video
            ref={player}
            src={src}
            controls
            preload="metadata"
            aria-label="Subject video"
            className="max-h-[45vh] w-full rounded-lg bg-media"
          />
        ) : null}
        {frames.length ? (
          <OpenedFrames
            caseId={caseId}
            frames={frames}
            selected={frame}
            onSelect={(f) => {
              setPicked(f?.sha256 ?? null)
              setDraft(null)
              onSelectClue(null)
              seek(f?.atS ?? null)
            }}
          />
        ) : null}
        {!isVideo || frame ? (
          <Picture
            key={frame}
            src={frame ? evidenceUrl(frame, caseId) : src}
            alt={isVideo ? "Frame of the video" : undefined}
            clues={
              isVideo ? clues.filter((c) => c.frame_sha256 === frame) : clues
            }
            selectedClueId={selectedClueId}
            onSelectClue={onSelectClue}
            draftBox={
              draft?.frame === frame ? boxFromPercent(draft.percent) : null
            }
            onDraw={
              readOnly
                ? undefined
                : (box) => setDraft({ percent: boxToPercent(box), frame })
            }
          />
        ) : null}
        {canMark && draft === null ? (
          <p className="text-xs text-muted-foreground">
            Drag over the picture to mark what you see.
          </p>
        ) : null}
        {draft ? (
          <ClueForm
            investigationId={investigation.id}
            percent={draft.percent}
            allowBox={!isVideo || draft.frame !== null}
            frame={frames.find((f) => f.sha256 === draft.frame) ?? null}
            onPercent={(percent) => setDraft({ ...draft, percent })}
            onDone={(clue) => {
              setDraft(null)
              if (clue) onSelectClue(clue.id)
            }}
          />
        ) : null}
        {filter && listed.length < clues.length ? (
          <p className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
            {listed.length} of {clues.length} clues are on this frame.
            <Button size="xs" variant="ghost" onClick={() => setPicked(null)}>
              Show all
            </Button>
          </p>
        ) : null}
        <ClueList
          investigationId={investigation.id}
          clues={listed}
          none={
            filter && clues.length
              ? "No clues on this frame yet."
              : "No clues yet. Mark what tells you where this is: a sign, a road marking, a skyline."
          }
          selectedClueId={selectedClueId}
          onSelectClue={onSelectClue}
          readOnly={readOnly}
        />
      </div>
    </section>
  )
}

function ClueForm({
  investigationId,
  percent,
  allowBox,
  frame,
  onPercent,
  onDone,
}: {
  investigationId: string
  percent: string[]
  allowBox: boolean
  /** Of a video, the frame that is shown: the clue is read on it. */
  frame: VideoFrame | null
  onPercent: (percent: string[]) => void
  onDone: (clue: ClueView | null) => void
}) {
  const [type, setType] = React.useState<ClueType>("text")
  const [summary, setSummary] = React.useState("")
  const add = useGeointMutation(investigationId, addClueMutation(), onDone)
  const { box: typedBox, invalid: boxInvalid } = readRegion(percent)

  return (
    <form
      aria-label="New clue"
      className="flex flex-col gap-2.5 rounded-lg border bg-card p-3"
      onSubmit={(e) => {
        e.preventDefault()
        if (!summary.trim() || boxInvalid) return
        add.mutate({
          path: { investigation_id: investigationId },
          body: {
            type,
            summary: summary.trim(),
            value: {
              ...(type === "text" ? { text: summary.trim() } : {}),
              ...(frame && frame.atS !== null ? { at_s: frame.atS } : {}),
            },
            ...(frame ? { frame_sha256: frame.sha256 } : {}),
            bbox: allowBox ? typedBox : null,
            confidence: 1,
          },
        })
      }}
    >
      <div className="flex flex-col gap-1">
        <label htmlFor="clue-type" className="text-xs font-medium">
          Kind of clue
        </label>
        <select
          id="clue-type"
          value={type}
          onChange={(e) => setType(e.target.value as ClueType)}
          className={inputClass}
        >
          {CLUE_TYPES.map((t) => (
            <option key={t} value={t}>
              {label(t)}
            </option>
          ))}
        </select>
      </div>
      <div className="flex flex-col gap-1">
        <label htmlFor="clue-summary" className="text-xs font-medium">
          What you see
        </label>
        <input
          id="clue-summary"
          autoFocus
          value={summary}
          maxLength={500}
          onChange={(e) => setSummary(e.target.value)}
          placeholder="Shop sign reads Ulica Długa"
          className={inputClass}
        />
      </div>
      {allowBox ? (
        <RegionFields
          legend="Region, in percent of the picture (optional)"
          percent={percent}
          onPercent={onPercent}
          invalid={boxInvalid}
        />
      ) : null}
      <div className="flex gap-2">
        <Button
          type="submit"
          size="sm"
          disabled={!summary.trim() || boxInvalid || add.isPending}
        >
          Add clue
        </Button>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          onClick={() => onDone(null)}
        >
          Cancel
        </Button>
      </div>
    </form>
  )
}

function ClueList({
  investigationId,
  clues,
  none,
  selectedClueId,
  onSelectClue,
  readOnly,
}: {
  investigationId: string
  clues: ClueView[]
  /** What to say when there is none. */
  none: string
  selectedClueId: string | null
  onSelectClue: (id: string | null) => void
  readOnly: boolean
}) {
  const decide = useGeointMutation(investigationId, decideClueMutation())
  if (clues.length === 0)
    return (
      <p className="rounded-lg border border-dashed p-3 text-sm text-muted-foreground">
        {none}
      </p>
    )
  return (
    <ul aria-label="Clues" className="flex flex-col gap-1.5">
      {clues.map((clue) => {
        const on = clue.id === selectedClueId
        const mark = markOf(clue.status)
        const at = clueMoment(clue)
        const set = (status: "accepted" | "rejected") =>
          decide.mutate({ path: { clue_id: clue.id }, body: { status } })
        return (
          <li
            key={clue.id}
            className={cn(
              "flex flex-col gap-1.5 rounded-lg border bg-card p-2.5",
              mark === "not_checked" && "border-dashed border-ai/60",
              on && "border-primary bg-selection"
            )}
          >
            <button
              type="button"
              aria-pressed={on}
              onClick={() => onSelectClue(on ? null : clue.id)}
              className="flex flex-col items-start gap-1 rounded-sm text-left"
            >
              <span className="flex flex-wrap items-center gap-1.5">
                <span className="text-xs text-muted-foreground">
                  {label(clue.type)}
                </span>
                {at !== null ? (
                  <span className="font-mono text-xs text-muted-foreground tabular-nums">
                    {timecode(at)}
                  </span>
                ) : null}
                <StateMark state={mark} />
                <FromAgent origin={clue.origin} />
              </span>
              <span
                className={cn(
                  "text-sm break-words",
                  mark === "ruled_out" && "text-muted-foreground line-through"
                )}
              >
                {clueName(clue)}
              </span>
            </button>
            {readOnly ? null : (
              <div className="flex gap-1.5">
                {clue.status !== "accepted" ? (
                  <Button
                    size="xs"
                    variant="outline"
                    disabled={decide.isPending}
                    aria-label={`Accept clue: ${clueName(clue)}`}
                    onClick={() => set("accepted")}
                  >
                    Accept
                  </Button>
                ) : null}
                {clue.status !== "rejected" ? (
                  <Button
                    size="xs"
                    variant="ghost"
                    disabled={decide.isPending}
                    aria-label={`Reject clue: ${clueName(clue)}`}
                    onClick={() => set("rejected")}
                  >
                    Reject
                  </Button>
                ) : null}
              </div>
            )}
          </li>
        )
      })}
    </ul>
  )
}
