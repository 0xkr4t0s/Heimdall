import * as React from "react"
import { PlusIcon } from "lucide-react"

import {
  addClueMutation,
  decideClueMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { ClueView, InvestigationView } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import {
  boxBetween,
  boxFromPercent,
  boxToPercent,
  CLUE_TYPES,
  clueName,
  evidenceUrl,
  isBbox,
  label,
  SUBJECT_KIND,
  type Bbox,
  type ClueType,
} from "./model"
import {
  CLUE_STATUS,
  CLUE_TONE,
  inputClass,
  PaneHeader,
  Pill,
  useGeointMutation,
} from "./parts"

// The media pane (13 §11): the subject with its clue boxes, and the clues as a list. Drag over the
// picture to mark a region, or use Add clue and type the region; both end in the same form.

/** The region of the clue being added, as the four percentages in the form (empty: no region). */
type Draft = { percent: string[] }
const NO_BOX = ["", "", "", ""]

export function MediaPane({
  investigation,
  clues,
  selectedClueId,
  onSelectClue,
  readOnly,
}: {
  investigation: InvestigationView
  clues: ClueView[]
  selectedClueId: string | null
  onSelectClue: (id: string | null) => void
  readOnly: boolean
}) {
  const [draft, setDraft] = React.useState<Draft | null>(null)
  const isVideo = investigation.subject_kind === "video"
  const src = evidenceUrl(investigation.subject_sha256, investigation.case_id)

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
          onClick={() => setDraft({ percent: NO_BOX })}
        >
          <PlusIcon />
          Add clue
        </Button>
      </PaneHeader>
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3">
        {isVideo ? (
          <video
            src={src}
            controls
            preload="metadata"
            aria-label="Subject video"
            className="max-h-[45vh] w-full rounded-lg bg-media"
          />
        ) : (
          <Picture
            src={src}
            clues={clues}
            selectedClueId={selectedClueId}
            onSelectClue={onSelectClue}
            draftBox={draft ? boxFromPercent(draft.percent) : null}
            onDraw={
              readOnly
                ? undefined
                : (box) => setDraft({ percent: boxToPercent(box) })
            }
          />
        )}
        {!isVideo && !readOnly && draft === null ? (
          <p className="text-xs text-muted-foreground">
            Drag over the picture to mark what you see.
          </p>
        ) : null}
        {draft ? (
          <ClueForm
            investigationId={investigation.id}
            percent={draft.percent}
            allowBox={!isVideo}
            onPercent={(percent) => setDraft({ percent })}
            onDone={(clue) => {
              setDraft(null)
              if (clue) onSelectClue(clue.id)
            }}
          />
        ) : null}
        <ClueList
          investigationId={investigation.id}
          clues={clues}
          selectedClueId={selectedClueId}
          onSelectClue={onSelectClue}
          readOnly={readOnly}
        />
      </div>
    </section>
  )
}

const BOX_STYLE: Record<string, string> = {
  proposed: "border-ai border-dashed",
  accepted: "border-primary",
  rejected: "border-muted-foreground border-dashed opacity-60",
}

function Picture({
  src,
  clues,
  selectedClueId,
  onSelectClue,
  draftBox,
  onDraw,
}: {
  src: string
  clues: ClueView[]
  selectedClueId: string | null
  onSelectClue: (id: string | null) => void
  draftBox: Bbox | null
  onDraw?: (box: Bbox) => void
}) {
  const surface = React.useRef<HTMLDivElement>(null)
  const start = React.useRef<{ x: number; y: number } | null>(null)
  const [dragBox, setDragBox] = React.useState<Bbox | null>(null)

  const at = (e: React.PointerEvent) => {
    const rect = surface.current?.getBoundingClientRect()
    if (!rect || rect.width === 0 || rect.height === 0) return null
    return {
      x: (e.clientX - rect.left) / rect.width,
      y: (e.clientY - rect.top) / rect.height,
    }
  }
  const shown = dragBox ?? draftBox

  return (
    <div className="flex justify-center rounded-lg bg-media">
      <div
        ref={surface}
        data-testid="subject-surface"
        className={cn(
          "relative touch-none select-none",
          onDraw && "cursor-crosshair"
        )}
        onPointerDown={(e) => {
          if (!onDraw || e.button !== 0) return
          if ((e.target as HTMLElement).closest("button")) return
          const p = at(e)
          if (!p) return
          e.currentTarget.setPointerCapture?.(e.pointerId)
          start.current = p
        }}
        onPointerMove={(e) => {
          const p = at(e)
          if (start.current && p) setDragBox(boxBetween(start.current, p))
        }}
        onPointerUp={(e) => {
          const p = at(e)
          const box = start.current && p ? boxBetween(start.current, p) : null
          start.current = null
          setDragBox(null)
          if (box) onDraw?.(box)
        }}
        onPointerCancel={() => {
          start.current = null
          setDragBox(null)
        }}
      >
        <img
          src={src}
          alt="Subject"
          draggable={false}
          className="block max-h-[55vh] w-auto max-w-full rounded-lg"
        />
        {clues.map((clue) =>
          isBbox(clue.bbox) ? (
            <button
              key={clue.id}
              type="button"
              aria-label={`Clue: ${clueName(clue)}, ${CLUE_STATUS[clue.status] ?? clue.status}`}
              aria-pressed={clue.id === selectedClueId}
              title={clueName(clue)}
              onClick={() =>
                onSelectClue(clue.id === selectedClueId ? null : clue.id)
              }
              className={cn(
                "absolute cursor-pointer rounded-[3px] border-2 bg-transparent shadow-[0_0_0_1px_rgb(0_0_0_/_0.35)] outline-offset-2",
                BOX_STYLE[clue.status] ?? "border-primary",
                clue.id === selectedClueId &&
                  "bg-primary/15 shadow-[0_0_0_2px_var(--ring)]"
              )}
              style={boxStyle(clue.bbox)}
            />
          ) : null
        )}
        {shown ? (
          <div
            aria-hidden="true"
            data-testid="draft-box"
            className="pointer-events-none absolute rounded-[3px] border-2 border-primary-foreground bg-primary/20 outline-1 outline-primary"
            style={boxStyle(shown)}
          />
        ) : null}
      </div>
    </div>
  )
}

function boxStyle([x0, y0, x1, y1]: Bbox): React.CSSProperties {
  return {
    left: `${x0 * 100}%`,
    top: `${y0 * 100}%`,
    width: `${(x1 - x0) * 100}%`,
    height: `${(y1 - y0) * 100}%`,
  }
}

const BOX_FIELDS = ["Left", "Top", "Right", "Bottom"] as const

function ClueForm({
  investigationId,
  percent,
  allowBox,
  onPercent,
  onDone,
}: {
  investigationId: string
  percent: string[]
  allowBox: boolean
  onPercent: (percent: string[]) => void
  onDone: (clue: ClueView | null) => void
}) {
  const [type, setType] = React.useState<ClueType>("text")
  const [summary, setSummary] = React.useState("")
  const add = useGeointMutation(investigationId, addClueMutation(), onDone)
  const typedBox = boxFromPercent(percent)
  const boxEmpty = percent.every((v) => v.trim() === "")
  const boxInvalid = !boxEmpty && typedBox === null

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
            value: type === "text" ? { text: summary.trim() } : {},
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
        <fieldset className="flex flex-col gap-1">
          <legend className="text-xs font-medium">
            Region, in percent of the picture (optional)
          </legend>
          <div className="grid grid-cols-4 gap-1.5">
            {BOX_FIELDS.map((name, i) => (
              <label
                key={name}
                className="flex flex-col gap-0.5 text-[11px] text-muted-foreground"
              >
                {name}
                <input
                  inputMode="decimal"
                  value={percent[i]}
                  onChange={(e) =>
                    onPercent(
                      percent.map((v, j) => (j === i ? e.target.value : v))
                    )
                  }
                  className={cn(inputClass, "font-mono tabular-nums")}
                />
              </label>
            ))}
          </div>
          {boxInvalid ? (
            <p role="alert" className="text-xs text-destructive">
              Give four numbers from 0 to 100, with right past left and bottom
              past top.
            </p>
          ) : null}
        </fieldset>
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
  selectedClueId,
  onSelectClue,
  readOnly,
}: {
  investigationId: string
  clues: ClueView[]
  selectedClueId: string | null
  onSelectClue: (id: string | null) => void
  readOnly: boolean
}) {
  const decide = useGeointMutation(investigationId, decideClueMutation())
  if (clues.length === 0)
    return (
      <p className="rounded-lg border border-dashed p-3 text-[13px] text-muted-foreground">
        No clues yet. Mark what tells you where this is: a sign, a road marking,
        a skyline.
      </p>
    )
  return (
    <ul aria-label="Clues" className="flex flex-col gap-1.5">
      {clues.map((clue) => {
        const on = clue.id === selectedClueId
        const set = (status: "accepted" | "rejected") =>
          decide.mutate({ path: { clue_id: clue.id }, body: { status } })
        return (
          <li
            key={clue.id}
            className={cn(
              "flex flex-col gap-1.5 rounded-lg border bg-card p-2.5",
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
                <Pill tone={CLUE_TONE[clue.status] ?? "neutral"}>
                  {CLUE_STATUS[clue.status] ?? clue.status}
                </Pill>
                {clue.origin === "ai" ? <Pill tone="ai">AI draft</Pill> : null}
              </span>
              <span
                className={cn(
                  "text-[13.5px] break-words",
                  clue.status === "rejected" &&
                    "text-muted-foreground line-through"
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
