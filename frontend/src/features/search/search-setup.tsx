import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { SearchIcon } from "lucide-react"

import { errorMessage } from "@/api/errors"
import {
  answerRecipeMutation,
  createJobMutation,
  getJobQueryKey,
  listAdaptersOptions,
  listJobsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { Field, FieldLabel } from "@/components/ui/field"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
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
  answers,
}: {
  caseId: string
  /** The chosen query images, in order. */
  frames: string[]
  recipe: "reverse_video_search" | "reverse_image_search"
  /** The waiting recipe this search is the answer to; it then goes on in that job. `engines` and
   * `geolocate` are what it was started with; no engines means every one that is on. */
  answers?: {
    jobId: string
    max: number
    engines: string[] | null
    geolocate: boolean
  }
}) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const adapters = useQuery(listAdaptersOptions())
  const engines = enginesOf(adapters.data ?? [])
  const [turnedOff, setOff] = React.useState<Set<string> | null>(null)
  const asked = answers?.engines
  const off =
    turnedOff ??
    new Set(
      asked
        ? engines.map((e) => e.name).filter((name) => !asked.includes(name))
        : readEnginesOff()
    )
  const chosen = engines.filter((e) => e.enabled && !off.has(e.name))
  const limit = Math.min(maxFrames(chosen.length), answers?.max ?? Infinity)
  const [geolocate, setGeolocate] = React.useState(answers?.geolocate ?? false)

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

  const answer = useMutation({
    ...answerRecipeMutation(),
    onSuccess: (_, { path }) => {
      void queryClient.invalidateQueries({ queryKey: getJobQueryKey({ path }) })
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
    },
  })
  const pending = search.isPending || answer.isPending
  const error = search.error ?? answer.error

  const submit = () => {
    const engineNames = chosen.map((e) => e.name)
    if (answers)
      answer.mutate({
        path: { job_id: answers.jobId },
        body: { chosen: frames, input: { engines: engineNames, geolocate } },
      })
    else
      search.mutate({
        path: { case_id: caseId },
        body: {
          adapters: engineNames,
          input: { max_results: MAX_RESULTS },
          each: frames.map((sha256) => ({ image_sha256: sha256 })),
          recipe,
        },
      })
  }

  const toggle = (name: string, on: boolean) => {
    const next = new Set(off)
    if (on) next.delete(name)
    else next.add(name)
    setOff(next)
    // The engines of one recipe are no preference for the next search.
    if (!asked) writeEnginesOff([...next])
  }

  // A recipe can go on with the geolocation alone when there is no engine to search on.
  const onlyGeolocate =
    answers !== undefined && geolocate && !engines.some((e) => e.enabled)
  const problem =
    frames.length === 0
      ? "Choose at least one frame."
      : chosen.length === 0 && !onlyGeolocate
        ? "Turn on at least one engine."
        : frames.length > limit
          ? `One search takes at most ${count(limit, "frame")} with ${count(chosen.length, "engine")}.`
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
      {answers ? (
        <Field orientation="horizontal" className="border-t pt-4">
          <Switch
            id="recipe-geolocate"
            checked={geolocate}
            onCheckedChange={setGeolocate}
          />
          <FieldLabel htmlFor="recipe-geolocate">
            Also open a geolocation on the first frame
          </FieldLabel>
        </Field>
      ) : null}
      <div className="flex flex-col gap-2 border-t pt-4">
        <Button disabled={problem !== null || pending} onClick={submit}>
          {pending ? <Spinner /> : <SearchIcon />}
          {onlyGeolocate
            ? "Open a geolocation"
            : searchLabel(frames.length, chosen.length)}
        </Button>
        <p
          className={
            error
              ? "text-base text-destructive"
              : "text-base text-muted-foreground"
          }
          role={error ? "alert" : undefined}
        >
          {error
            ? errorMessage(error)
            : (problem ?? "Results stream in per engine as each one finishes.")}
        </p>
      </div>
    </section>
  )
}

function count(n: number, what: string): string {
  return n === 1 ? `1 ${what}` : `${n} ${what}s`
}

function searchLabel(frames: number, engines: number): string {
  if (frames === 0) return "Search"
  return `Search ${count(frames, "frame")} on ${count(engines, "engine")}`
}
