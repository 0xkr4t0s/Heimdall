import * as React from "react"
import {
  useInfiniteQuery,
  useMutation,
  useQueryClient,
} from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { FilmIcon, LinkIcon, UploadIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import { evidenceInfiniteOptions } from "@/api/infinite"
import {
  createJobMutation,
  jobResultsOptions,
  listEvidenceInfiniteQueryKey,
  listJobsQueryKey,
  uploadEvidenceMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { EvidenceOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { TERMINAL_JOB } from "@/features/jobs/job-events"
import { useJobEvents } from "@/features/jobs/use-job-events"
import { cn } from "@/lib/utils"
import { CropDialog } from "./crop-dialog"
import { FrameStrip } from "./frame-strip"
import { KEYFRAMES, evidenceUrl, type Frame } from "./model"
import { SearchSetup } from "./search-setup"
import { useFrames } from "./use-frames"

const INGEST = "media_ingest"

/**
 * MV-001/006: start a reverse search from an image (upload, paste, link or one in the case) or a
 * video (its keyframes open the video workspace).
 */
export function NewSearchPage({
  caseId,
  images,
  onImagesChange,
}: {
  caseId: string
  /** The chosen images, kept in the URL. */
  images: string[]
  onImagesChange: (images: string[]) => void
}) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const frames = useFrames(caseId, images)
  const [cropping, setCropping] = React.useState<Frame | null>(null)
  const [url, setUrl] = React.useState("")
  const [ingestJob, setIngestJob] = React.useState<string | null>(null)
  const [dragging, setDragging] = React.useState(false)
  const fileInput = React.useRef<HTMLInputElement>(null)

  const add = React.useCallback(
    (sha256: string) => {
      if (!images.includes(sha256)) onImagesChange([...images, sha256])
    },
    [images, onImagesChange]
  )

  const keyframes = useMutation({
    ...createJobMutation(),
    onSuccess: ({ job_id }) => {
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
      void navigate({
        to: "/cases/$caseId/jobs/$jobId",
        params: { caseId, jobId: job_id },
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  /** An image joins the search; a video goes to the video workspace through its keyframes. */
  const choose = React.useCallback(
    (sha256: string, mime: string) => {
      if (mime.startsWith("image/")) add(sha256)
      else if (mime.startsWith("video/"))
        keyframes.mutate({
          path: { case_id: caseId },
          body: {
            adapters: [KEYFRAMES],
            input: { video_sha256: sha256 },
            recipe: "reverse_video_search",
          },
        })
      else toast.error(`That file is ${mime}, not an image or a video.`)
    },
    [add, caseId, keyframes]
  )

  const upload = useMutation({
    ...uploadEvidenceMutation(),
    onSuccess: (item) => {
      void queryClient.invalidateQueries({
        queryKey: listEvidenceInfiniteQueryKey({ path: { case_id: caseId } }),
      })
      choose(item.sha256, item.mime)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const uploadFiles = (files: Iterable<File>) => {
    for (const file of files)
      upload.mutate({ path: { case_id: caseId }, body: { file } })
  }

  const ingest = useMutation({
    ...createJobMutation(),
    onSuccess: ({ job_id }) => setIngestJob(job_id),
  })

  // Paste an image anywhere on the page.
  React.useEffect(() => {
    const onPaste = (e: ClipboardEvent) => {
      const files = Array.from(e.clipboardData?.files ?? [])
      if (files.length === 0) return
      e.preventDefault()
      uploadFiles(files)
    }
    window.addEventListener("paste", onPaste)
    return () => window.removeEventListener("paste", onPaste)
  })

  return (
    <div className="flex flex-col gap-5">
      <div className="flex flex-wrap items-start gap-5">
        <div className="flex min-w-0 flex-[2_1_560px] flex-col gap-4">
          <section
            aria-label="Add an image or video"
            onDragOver={(e) => {
              e.preventDefault()
              setDragging(true)
            }}
            onDragLeave={() => setDragging(false)}
            onDrop={(e) => {
              e.preventDefault()
              setDragging(false)
              uploadFiles(Array.from(e.dataTransfer.files))
            }}
            className={cn(
              "flex flex-col gap-4 rounded-xl border bg-card px-5 py-4",
              dragging && "outline-2 outline-ring outline-dashed"
            )}
          >
            <p className="text-muted-foreground">
              Drop, paste or upload an image or a video. A video opens its
              keyframes so you can pick frames.
            </p>
            <div className="flex flex-wrap items-center gap-3">
              <input
                ref={fileInput}
                type="file"
                accept="image/*,video/*"
                multiple
                hidden
                aria-label="Upload images or a video"
                onChange={(e) => {
                  uploadFiles(Array.from(e.target.files ?? []))
                  e.target.value = ""
                }}
              />
              <Button
                variant="outline"
                disabled={upload.isPending}
                onClick={() => fileInput.current?.click()}
              >
                {upload.isPending ? <Spinner /> : <UploadIcon />}
                Upload
              </Button>
              <form
                className="flex min-w-0 flex-1 basis-72 gap-2"
                onSubmit={(e) => {
                  e.preventDefault()
                  if (!url.trim()) return
                  setIngestJob(null)
                  ingest.mutate({
                    path: { case_id: caseId },
                    body: { adapters: [INGEST], input: { url: url.trim() } },
                  })
                }}
              >
                <Input
                  type="url"
                  placeholder="https://… link to an image or video"
                  aria-label="Image or video link"
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                />
                <Button
                  type="submit"
                  variant="outline"
                  disabled={
                    !url.trim() || ingest.isPending || ingestJob !== null
                  }
                >
                  {ingest.isPending || ingestJob ? <Spinner /> : <LinkIcon />}
                  Fetch
                </Button>
              </form>
            </div>
            {ingest.error ? (
              <p role="alert" className="text-base text-destructive">
                {errorMessage(ingest.error)}
              </p>
            ) : null}
            {ingestJob ? (
              <IngestWatcher
                key={ingestJob}
                jobId={ingestJob}
                caseId={caseId}
                onDone={(sha, mime) => {
                  setIngestJob(null)
                  setUrl("")
                  choose(sha, mime)
                }}
                onFailed={(message) => {
                  setIngestJob(null)
                  toast.error(message)
                }}
              />
            ) : null}
            <CaseMedia caseId={caseId} chosen={images} onPick={choose} />
          </section>
          <section
            aria-label="Images to search"
            className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
          >
            <h2 className="text-lg font-semibold">Images to search</h2>
            {frames.length === 0 ? (
              <p className="text-base text-muted-foreground">
                No images yet. Add one above.
              </p>
            ) : (
              <FrameStrip
                caseId={caseId}
                frames={frames}
                selected={new Set(images)}
                onCrop={setCropping}
                geolocate
                onRemove={(f) =>
                  onImagesChange(images.filter((s) => s !== f.sha256))
                }
              />
            )}
          </section>
        </div>
        <div className="flex min-w-0 flex-[1_1_300px] flex-col gap-4">
          <SearchSetup
            caseId={caseId}
            frames={images}
            recipe="reverse_image_search"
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
          add(crop.sha256)
        }}
      />
    </div>
  )
}

/** Images and videos already in the case. */
function CaseMedia({
  caseId,
  chosen,
  onPick,
}: {
  caseId: string
  chosen: string[]
  onPick: (sha256: string, mime: string) => void
}) {
  const evidence = useInfiniteQuery(evidenceInfiniteOptions(caseId))
  const media = (evidence.data?.pages.flatMap((p) => p.items) ?? []).filter(
    (i) => i.mime.startsWith("image/") || i.mime.startsWith("video/")
  )
  if (evidence.isPending) return <Skeleton className="h-20 w-full" />
  if (media.length === 0) return null
  return (
    <div className="flex flex-col gap-2 border-t pt-4">
      <h3 className="text-sm text-muted-foreground">From this case</h3>
      <ul className="flex gap-2.5 overflow-x-auto pb-1">
        {media.map((item) => (
          <li key={item.sha256} className="shrink-0">
            <MediaButton
              item={item}
              on={chosen.includes(item.sha256)}
              onPick={onPick}
            />
          </li>
        ))}
      </ul>
      {evidence.hasNextPage ? (
        <Button
          variant="ghost"
          size="sm"
          className="self-start"
          onClick={() => void evidence.fetchNextPage()}
        >
          Show more
        </Button>
      ) : null}
    </div>
  )
}

function MediaButton({
  item,
  on,
  onPick,
}: {
  item: EvidenceOut
  on: boolean
  onPick: (sha256: string, mime: string) => void
}) {
  const name = item.original_name ?? item.sha256.slice(0, 12)
  const video = item.mime.startsWith("video/")
  return (
    <button
      type="button"
      disabled={on}
      title={video ? `Pick frames from ${name}` : `Search for ${name}`}
      onClick={() => onPick(item.sha256, item.mime)}
      className="flex w-28 flex-col gap-1 text-left disabled:opacity-50"
    >
      <span className="flex aspect-video w-full items-center justify-center overflow-hidden rounded-md bg-media text-primary-foreground">
        {video ? (
          <FilmIcon className="size-5" aria-hidden="true" />
        ) : (
          <img
            src={evidenceUrl(item.sha256, item.case_id)}
            alt=""
            loading="lazy"
            className="size-full object-contain"
          />
        )}
      </span>
      <span className="truncate text-xs">{name}</span>
    </button>
  )
}

/** Follows a media_ingest job until it has the downloaded file. */
function IngestWatcher({
  jobId,
  caseId,
  onDone,
  onFailed,
}: {
  jobId: string
  caseId: string
  onDone: (sha256: string, mime: string) => void
  onFailed: (message: string) => void
}) {
  const queryClient = useQueryClient()
  const live = useJobEvents(jobId, caseId)
  const status = live.status
  const run = Object.values(live.runs)[0]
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
        const item = results.find((r) => r.kind === "MediaItem")?.payload
        if (stale) return
        if (item && typeof item.media_sha256 === "string")
          callbacks.current.onDone(item.media_sha256, String(item.mime))
        else
          callbacks.current.onFailed(
            run?.errorMessage ?? "The link could not be fetched."
          )
      } catch (e) {
        if (!stale) callbacks.current.onFailed(errorMessage(e))
      }
    })()
    return () => {
      stale = true
    }
  }, [status, jobId, queryClient, run?.errorMessage])

  return (
    <p className="text-base text-muted-foreground" role="status">
      {run?.message ?? "Fetching the link…"}
    </p>
  )
}
