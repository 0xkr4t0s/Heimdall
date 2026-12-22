import * as React from "react"

import type { JobOut } from "@/api/gen/types.gen"
import { StatusBadge, type Status } from "@/components/status-badge"
import { Button } from "@/components/ui/button"
import { Progress } from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import { TERMINAL_JOB } from "@/features/jobs/job-events"
import { useJobEvents } from "@/features/jobs/use-job-events"
import {
  recipeRun,
  startedWith,
  waitsForChoice,
} from "@/features/recipes/model"
import { CropDialog } from "./crop-dialog"
import { FrameStrip } from "./frame-strip"
import { KEYFRAMES, evidenceUrl, keyframesOf, type Frame } from "./model"
import { SearchSetup } from "./search-setup"
import { useFrames } from "./use-frames"
import { useJobResults } from "./use-job-results"

/**
 * MV-001: the video workspace of a keyframes job. Frames stream in as they are saved; the operator
 * picks frames (or crops of them), switches engines on or off and searches them all at once.
 */
export function VideoWorkspace({
  job,
  cropShas,
  onCropsChange,
}: {
  job: JobOut
  /** Crops made here, kept in the URL so they survive a reload. */
  cropShas: string[]
  onCropsChange: (cropShas: string[]) => void
}) {
  const caseId = job.case_id
  const crops = useFrames(caseId, cropShas)
  const run = job.runs.find((r) => r.adapter === KEYFRAMES)
  const live = useJobEvents(job.id, caseId, !TERMINAL_JOB.has(job.status))
  const results = useJobResults(job.id, live)
  const liveRun = run ? live.runs[run.id] : undefined
  const status = (liveRun?.status ?? run?.status ?? job.status) as Status
  const keyframes = keyframesOf(results.data ?? [])
  const frames = [...keyframes, ...crops]
  const [selected, setSelected] = React.useState<string[]>([])
  const [cropping, setCropping] = React.useState<Frame | null>(null)
  // A server-side recipe that waits: the search goes on in its job (CORE-013).
  const asks = waitsForChoice(job) ? recipeRun(job)?.question : null
  const video = React.useRef<HTMLVideoElement>(null)
  const videoSha =
    typeof run?.input.video_sha256 === "string" ? run.input.video_sha256 : null

  const toggle = (sha: string) =>
    setSelected((s) =>
      s.includes(sha) ? s.filter((x) => x !== sha) : [...s, sha]
    )
  const seek = (seconds: number) => {
    if (video.current) video.current.currentTime = seconds
  }
  const chosen = frames.map((f) => f.sha256).filter((s) => selected.includes(s))

  return (
    <div className="flex flex-col gap-5">
      <div className="flex flex-wrap items-start gap-5">
        <div className="flex min-w-0 flex-[2_1_560px] flex-col gap-4">
          {videoSha ? (
            <video
              ref={video}
              src={evidenceUrl(videoSha, caseId)}
              controls
              preload="metadata"
              aria-label="Source video"
              className="aspect-video w-full rounded-xl bg-media"
            />
          ) : null}
          <section
            aria-label="Keyframes"
            className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
          >
            <div className="flex flex-wrap items-center gap-3">
              <h2 className="text-lg font-semibold">Frames</h2>
              <StatusBadge status={status} />
              <span className="text-sm text-muted-foreground">
                {liveRun?.message && status === "running"
                  ? liveRun.message
                  : countLabel(keyframes.length, crops.length)}
              </span>
              <div className="flex-1" />
              <Button
                variant="ghost"
                size="sm"
                disabled={frames.length === 0}
                onClick={() => setSelected(frames.map((f) => f.sha256))}
              >
                Select all
              </Button>
              <Button
                variant="ghost"
                size="sm"
                disabled={selected.length === 0}
                onClick={() => setSelected([])}
              >
                Clear
              </Button>
            </div>
            {status === "running" ? (
              <Progress
                value={liveRun?.pct ?? 0}
                aria-label="Keyframe progress"
              />
            ) : null}
            {status === "failed" ? (
              <p className="text-base">
                <span className="font-semibold text-destructive">
                  {liveRun?.errorClass ?? run?.error_class ?? "Failed"}
                </span>
                <span className="text-text-secondary">
                  :{" "}
                  {liveRun?.errorMessage ??
                    run?.error_message ??
                    "the keyframes could not be made."}
                </span>
              </p>
            ) : null}
            {results.isPending ? (
              <Skeleton className="h-28 w-full" />
            ) : frames.length === 0 ? (
              <p className="text-base text-muted-foreground">
                {TERMINAL_JOB.has(live.status ?? job.status)
                  ? "No frames were saved."
                  : "Frames appear here as they are saved."}
              </p>
            ) : (
              <FrameStrip
                caseId={caseId}
                frames={frames}
                selected={new Set(selected)}
                onToggle={toggle}
                onSeek={seek}
                onCrop={setCropping}
                geolocate
                onRemove={(f) => {
                  onCropsChange(cropShas.filter((c) => c !== f.sha256))
                  setSelected((s) => s.filter((x) => x !== f.sha256))
                }}
                removable={(f) => cropShas.includes(f.sha256)}
                busy={status === "running"}
              />
            )}
            <p className="text-sm text-muted-foreground">
              Select frames to search. Crop a frame to search for one part of
              it.
            </p>
          </section>
        </div>
        <div className="flex min-w-0 flex-[1_1_300px] flex-col gap-4">
          <SearchSetup
            caseId={caseId}
            frames={chosen}
            recipe="reverse_video_search"
            answers={
              asks
                ? { jobId: job.id, max: asks.max, ...startedWith(job) }
                : undefined
            }
          />
        </div>
      </div>
      <CropDialog
        caseId={caseId}
        frame={cropping}
        onOpenChange={(open) => {
          if (!open) setCropping(null)
        }}
        onCropped={(crop) => {
          setCropping(null)
          if (!cropShas.includes(crop.sha256))
            onCropsChange([...cropShas, crop.sha256])
          setSelected((s) =>
            s.includes(crop.sha256) ? s : [...s, crop.sha256]
          )
        }}
      />
    </div>
  )
}

function countLabel(keyframes: number, crops: number): string {
  const k = keyframes === 1 ? "1 keyframe" : `${keyframes} keyframes`
  if (crops === 0) return k
  return `${k}, ${crops === 1 ? "1 crop" : `${crops} crops`}`
}
