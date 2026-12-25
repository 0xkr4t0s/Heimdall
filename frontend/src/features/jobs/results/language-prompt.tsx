import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  listJobsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { percent } from "./parts"

// AI-019: a transcript that a language's own speech model would do better, or whose language nobody
// is sure of, asks the operator. Nothing is downloaded without this click.

export type LanguageModel = {
  language: string
  title: string
  bytes: number
  installed: boolean
}

export type Transcript = {
  media_sha256: string
  transcript_sha256: string | null
  task: "transcribe" | "translate"
  language: string | null
  language_probability: number | null
  duration_s: number | null
  model: string
  segments: {
    start_s: number
    end_s: number
    text: string
    avg_logprob: number
  }[]
  /** Whether the language's own model wrote this, or isn't on the machine. */
  own_model?: "used" | "missing"
  /** Only when the language is in doubt, the likeliest first. */
  likely_languages?: { language: string; probability: number }[]
  /** Only when there is a choice to make. */
  language_models?: LanguageModel[]
}

// The browser says Bangla, the rest of Heimdall Bengali.
const NAMES: Record<string, string> = { bn: "Bengali" }

export function languageName(code: string) {
  if (code in NAMES) return NAMES[code]
  try {
    return new Intl.DisplayNames("en", { type: "language" }).of(code) ?? code
  } catch {
    return code
  }
}

const size = (bytes: number) =>
  bytes >= 1e9
    ? `${(bytes / 1e9).toFixed(1)} GB`
    : `${Math.round(bytes / 1e6)} MB`

const download = (model: LanguageModel | undefined) =>
  model && !model.installed ? size(model.bytes) : null

export function LanguagePrompt({
  data,
  caseId,
  children,
}: {
  data: Transcript
  caseId: string
  /** What to do after the new transcript, where that isn't plain. */
  children?: React.ReactNode
}) {
  const models = data.language_models ?? []
  const likely = data.likely_languages ?? []
  if (!models.length) return null
  // A language with a model of its own is always among the choices: the general model often takes it
  // for a neighbour.
  const choices = likely.length
    ? [
        ...likely.map((l) => l.language),
        ...models
          .map((m) => m.language)
          .filter((code) => !likely.some((l) => l.language === code)),
      ]
    : data.language
      ? [data.language]
      : []
  return (
    <Prompt
      data={data}
      caseId={caseId}
      models={models}
      choices={choices}
      unsure={likely.length > 0}
    >
      {children}
    </Prompt>
  )
}

function Prompt({
  data,
  caseId,
  models,
  choices,
  unsure,
  children,
}: {
  data: Transcript
  caseId: string
  models: LanguageModel[]
  choices: string[]
  unsure: boolean
  children?: React.ReactNode
}) {
  const id = React.useId()
  const queryClient = useQueryClient()
  const start = useMutation({
    ...createJobMutation(),
    onSuccess: () =>
      queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      }),
  })
  const modelOf = (code: string) => models.find((m) => m.language === code)
  const run = (code: string) =>
    start.mutate({
      path: { case_id: caseId },
      body: {
        adapters: [
          modelOf(code) ? "media_transcribe_language" : "media_transcribe",
        ],
        input: { media_sha256: data.media_sha256, language: code },
      },
    })
  const share = (code: string) =>
    data.likely_languages?.find((l) => l.language === code)?.probability
  const [only] = choices
  const onlySize = download(modelOf(only))
  return (
    <section
      aria-labelledby={id}
      className="flex flex-col gap-2 rounded-lg border bg-secondary px-3 py-2.5"
    >
      <h4 id={id} className="font-medium">
        {unsure
          ? "Which language is this?"
          : data.language_probability == null
            ? `${languageName(only)} needs its own speech model`
            : `This sounds like ${languageName(only)}`}
      </h4>
      <p className="text-text-secondary">
        {unsure
          ? "Heimdall isn't sure, and a wrong guess gives a wrong transcript. Pick the language to write it down again."
          : `The general speech model can't write ${languageName(only)} down. A model made for it can${
              onlySize ? `, after a download of ${onlySize}` : ""
            }. The recording stays on this machine.`}
      </p>
      {start.data ? (
        <p role="status">
          Started.{" "}
          <Link
            to="/cases/$caseId/jobs/$jobId"
            params={{ caseId, jobId: start.data.job_id }}
            className="underline underline-offset-4"
          >
            Open the new transcript's job
          </Link>
          {children ? (
            <span className="mt-1 block text-text-secondary">{children}</span>
          ) : null}
        </p>
      ) : (
        <div className="flex flex-wrap gap-2">
          {unsure ? (
            choices.map((code) => {
              const p = share(code)
              const bytes = download(modelOf(code))
              const notes = [
                p != null ? percent(p) : null,
                bytes ? `downloads ${bytes}` : null,
              ].filter(Boolean)
              return (
                <Button
                  key={code}
                  size="sm"
                  variant="outline"
                  disabled={start.isPending}
                  onClick={() => run(code)}
                >
                  {languageName(code)}
                  {notes.length ? (
                    <span className="font-normal text-muted-foreground">
                      {notes.join(", ")}
                    </span>
                  ) : null}
                </Button>
              )
            })
          ) : (
            <Button
              size="sm"
              disabled={start.isPending}
              onClick={() => run(only)}
            >
              {onlySize ? "Download and transcribe" : "Transcribe again"}
            </Button>
          )}
        </div>
      )}
      {start.error ? (
        <p role="alert" className="text-destructive">
          {errorMessage(start.error)}
        </p>
      ) : null}
    </section>
  )
}
