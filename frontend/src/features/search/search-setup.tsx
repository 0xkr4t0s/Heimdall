import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { SearchIcon } from "lucide-react"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  listAdaptersOptions,
  listJobsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { EngineToggles } from "./engine-toggles"
import {
  MAX_RESULTS,
  enginesOf,
  maxFrames,
  readEnginesOff,
  writeEnginesOff,
} from "./model"

/**
 * MV-001/006: submit each chosen frame to every engine that is on, as one job
 * (frames times engines), then open its results.
 */
export function SearchSetup({
  caseId,
  frames,
  recipe,
}: {
  caseId: string
  /** The chosen query images, in order. */
  frames: string[]
  recipe: "reverse_video_search" | "reverse_image_search"
}) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const adapters = useQuery(listAdaptersOptions())
  const engines = enginesOf(adapters.data ?? [])
  const [off, setOff] = React.useState(() => new Set(readEnginesOff()))
  const chosen = engines.filter((e) => e.enabled && !off.has(e.name))
  const limit = maxFrames(chosen.length)

  const search = useMutation({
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
  })

  const toggle = (name: string, on: boolean) => {
    const next = new Set(off)
    if (on) next.delete(name)
    else next.add(name)
    setOff(next)
    writeEnginesOff([...next])
  }

  const problem =
    frames.length === 0
      ? "Choose at least one frame."
      : chosen.length === 0
        ? "Turn on at least one engine."
        : frames.length > limit
          ? `One search takes at most ${limit} frames with ${chosen.length} engines.`
          : null

  return (
    <section
      aria-label="Search"
      className="flex flex-col gap-4 rounded-xl border bg-card px-5 py-4"
    >
      {adapters.isPending ? (
        <Spinner />
      ) : (
        <EngineToggles engines={engines} off={off} onChange={toggle} />
      )}
      <div className="flex flex-col gap-2 border-t pt-4">
        <Button
          disabled={problem !== null || search.isPending}
          onClick={() =>
            search.mutate({
              path: { case_id: caseId },
              body: {
                adapters: chosen.map((e) => e.name),
                input: { max_results: MAX_RESULTS },
                each: frames.map((sha256) => ({ image_sha256: sha256 })),
                recipe,
              },
            })
          }
        >
          {search.isPending ? <Spinner /> : <SearchIcon />}
          {searchLabel(frames.length, chosen.length)}
        </Button>
        <p
          className={
            search.error
              ? "text-base text-destructive"
              : "text-base text-muted-foreground"
          }
          role={search.error ? "alert" : undefined}
        >
          {search.error
            ? errorMessage(search.error)
            : (problem ?? "Results stream in per engine as each one finishes.")}
        </p>
      </div>
    </section>
  )
}

function searchLabel(frames: number, engines: number): string {
  if (frames === 0) return "Search"
  const f = frames === 1 ? "1 frame" : `${frames} frames`
  const e = engines === 1 ? "1 engine" : `${engines} engines`
  return `Search ${f} on ${e}`
}
