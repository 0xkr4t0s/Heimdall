import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  getJobOptions,
  jobResultsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Field, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { TERMINAL_JOB } from "@/features/jobs/job-events"
import { useJobEvents } from "@/features/jobs/use-job-events"
import { CROP, evidenceUrl, type Frame } from "./model"

type Box = { x: number; y: number; width: number; height: number }
const MIN_SIDE = 16

export function clampBox(box: Box, w: number, h: number): Box {
  const x = Math.max(0, Math.min(Math.round(box.x), w - 1))
  const y = Math.max(0, Math.min(Math.round(box.y), h - 1))
  return {
    x,
    y,
    width: Math.max(1, Math.min(Math.round(box.width), w - x)),
    height: Math.max(1, Math.min(Math.round(box.height), h - y)),
  }
}

/**
 * MV-001: draw a box on a frame (or type it) and cut it out as derived evidence (media_crop).
 * The box is in the image's own pixels, as the browser shows it.
 */
export function CropDialog({
  caseId,
  frame,
  onOpenChange,
  onCropped,
}: {
  caseId: string
  frame: Frame | null
  onOpenChange: (open: boolean) => void
  onCropped: (crop: Frame) => void
}) {
  return (
    <Dialog open={frame !== null} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-3xl">
        {frame ? (
          <CropForm
            key={frame.sha256}
            caseId={caseId}
            frame={frame}
            onCropped={onCropped}
          />
        ) : null}
      </DialogContent>
    </Dialog>
  )
}

function CropForm({
  caseId,
  frame,
  onCropped,
}: {
  caseId: string
  frame: Frame
  onCropped: (crop: Frame) => void
}) {
  const image = React.useRef<HTMLImageElement>(null)
  const [natural, setNatural] = React.useState<{ w: number; h: number } | null>(
    null
  )
  const [box, setBox] = React.useState<Box | null>(null)
  const drag = React.useRef<{ x: number; y: number } | null>(null)
  const [jobId, setJobId] = React.useState<string | null>(null)
  const [failure, setFailure] = React.useState<string | null>(null)

  const create = useMutation({
    ...createJobMutation(),
    onSuccess: (r) => setJobId(r.job_id),
  })

  /** Pointer position in image pixels. */
  const toImage = (e: React.PointerEvent): { x: number; y: number } | null => {
    const el = image.current
    if (!el || !natural) return null
    const rect = el.getBoundingClientRect()
    if (rect.width === 0 || rect.height === 0) return null
    return {
      x: ((e.clientX - rect.left) / rect.width) * natural.w,
      y: ((e.clientY - rect.top) / rect.height) * natural.h,
    }
  }

  const onPointerDown = (e: React.PointerEvent) => {
    const p = toImage(e)
    if (!p) return
    e.currentTarget.setPointerCapture(e.pointerId)
    drag.current = p
  }
  const onPointerMove = (e: React.PointerEvent) => {
    const start = drag.current
    const p = toImage(e)
    if (!start || !p || !natural) return
    setBox(
      clampBox(
        {
          x: Math.min(start.x, p.x),
          y: Math.min(start.y, p.y),
          width: Math.abs(p.x - start.x),
          height: Math.abs(p.y - start.y),
        },
        natural.w,
        natural.h
      )
    )
  }
  const onPointerUp = () => {
    drag.current = null
  }

  const setField = (key: keyof Box, value: string) => {
    if (!natural) return
    const current = box ?? { x: 0, y: 0, width: natural.w, height: natural.h }
    setBox({ ...current, [key]: Math.max(0, Math.round(Number(value) || 0)) })
  }

  const tooSmall = box !== null && Math.min(box.width, box.height) < MIN_SIDE
  const outside =
    box !== null &&
    natural !== null &&
    (box.x + box.width > natural.w || box.y + box.height > natural.h)
  const working = create.isPending || (jobId !== null && failure === null)
  const errorText =
    failure ?? (create.error ? errorMessage(create.error) : null)

  return (
    <>
      <DialogHeader>
        <DialogTitle>Crop the frame</DialogTitle>
        <DialogDescription>
          Drag over the part to search for, such as a sign or a face. The crop
          is saved as evidence derived from this frame.
        </DialogDescription>
      </DialogHeader>
      <div className="flex justify-center overflow-hidden rounded-lg bg-media">
        <div
          className="relative touch-none select-none"
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          data-testid="crop-area"
        >
          <img
            ref={image}
            src={evidenceUrl(frame.sha256, caseId)}
            alt="Frame to crop"
            draggable={false}
            onLoad={(e) =>
              setNatural({
                w: e.currentTarget.naturalWidth,
                h: e.currentTarget.naturalHeight,
              })
            }
            className="block max-h-[60vh] w-auto max-w-full"
          />
          {box && natural ? (
            <div
              aria-hidden="true"
              className="pointer-events-none absolute border-2 border-primary-foreground shadow-[0_0_0_9999px_rgb(0_0_0_/_0.45)] outline-1 outline-primary"
              style={{
                left: `${(100 * box.x) / natural.w}%`,
                top: `${(100 * box.y) / natural.h}%`,
                width: `${(100 * box.width) / natural.w}%`,
                height: `${(100 * box.height) / natural.h}%`,
              }}
            />
          ) : null}
        </div>
      </div>
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
        {(["x", "y", "width", "height"] as const).map((key) => (
          <Field key={key}>
            <FieldLabel htmlFor={`crop-${key}`}>{BOX_LABEL[key]}</FieldLabel>
            <Input
              id={`crop-${key}`}
              type="number"
              min={0}
              inputMode="numeric"
              className="font-mono tabular-nums"
              disabled={!natural || working}
              value={box ? box[key] : ""}
              onChange={(e) => setField(key, e.target.value)}
            />
          </Field>
        ))}
      </div>
      {outside && natural ? (
        <p className="text-base text-destructive">
          The box goes past the edge of the {natural.w}×{natural.h} frame.
        </p>
      ) : null}
      {tooSmall ? (
        <p className="text-base text-destructive">
          Make the crop at least {MIN_SIDE} px on each side. Engines can't match
          anything smaller.
        </p>
      ) : null}
      {errorText ? (
        <p role="alert" className="text-base text-destructive">
          {errorText}
        </p>
      ) : null}
      {jobId && failure === null ? (
        <CropWatcher
          jobId={jobId}
          caseId={caseId}
          frame={frame}
          onDone={onCropped}
          onFailed={setFailure}
        />
      ) : null}
      <DialogFooter>
        <Button
          disabled={!box || tooSmall || outside || working}
          onClick={() => {
            if (!box) return
            setFailure(null)
            setJobId(null)
            create.mutate({
              path: { case_id: caseId },
              body: {
                adapters: [CROP],
                input: { image_sha256: frame.sha256, ...box },
              },
            })
          }}
        >
          {working ? <Spinner /> : null}
          Crop frame
        </Button>
      </DialogFooter>
    </>
  )
}

const BOX_LABEL = { x: "Left", y: "Top", width: "Width", height: "Height" }

/** Follows the crop job until it finishes, then hands over the new image. */
function CropWatcher({
  jobId,
  caseId,
  frame,
  onDone,
  onFailed,
}: {
  jobId: string
  caseId: string
  frame: Frame
  onDone: (crop: Frame) => void
  onFailed: (message: string) => void
}) {
  const queryClient = useQueryClient()
  const live = useJobEvents(jobId, caseId)
  const status = live.status
  const callbacks = React.useRef({ onDone, onFailed })
  React.useEffect(() => {
    callbacks.current = { onDone, onFailed }
  })

  React.useEffect(() => {
    if (status === null || !TERMINAL_JOB.has(status)) return
    let stale = false
    void (async () => {
      try {
        const results = await queryClient.fetchQuery(
          jobResultsOptions({ path: { job_id: jobId } })
        )
        const crop = results.find((r) => r.kind === "Crop")?.payload
        if (stale) return
        if (status === "succeeded" && crop) {
          callbacks.current.onDone({
            sha256: String(crop.sha256),
            width: Number(crop.width),
            height: Number(crop.height),
            cropOf: frame.sha256,
          })
          return
        }
        const job = await queryClient.fetchQuery(
          getJobOptions({ path: { job_id: jobId } })
        )
        const run = job.runs[0]
        if (!stale)
          callbacks.current.onFailed(
            run?.error_message ?? `The crop job ended as ${status}. Try again.`
          )
      } catch (e) {
        if (!stale) callbacks.current.onFailed(errorMessage(e))
      }
    })()
    return () => {
      stale = true
    }
  }, [status, jobId, frame.sha256, queryClient])

  return null
}
