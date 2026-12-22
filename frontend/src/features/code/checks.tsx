import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  getCodeChecksOptions,
  getCodeChecksQueryKey,
  startCodeChecksMutation,
  stopCodeChecksMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CodeChangeOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { FieldError } from "@/components/ui/field"
import { Spinner } from "@/components/ui/spinner"
import { formatDuration } from "@/lib/format"

/** The checks that ended last, when they are this session's. */
export function useChecks(session: string) {
  const checks = useQuery({
    ...getCodeChecksOptions(),
    refetchInterval: (query) => (query.state.data?.running ? 2_000 : 15_000),
  })
  const last = checks.data?.last
  return {
    running: checks.data?.running ?? null,
    last: last?.session === session ? last : null,
  }
}

/** The repository's checks on this change, run in the coding container. */
export function Checks({ change }: { change: CodeChangeOut }) {
  const queryClient = useQueryClient()
  const { running, last } = useChecks(change.session)
  const settled = () =>
    queryClient.invalidateQueries({ queryKey: getCodeChecksQueryKey() })
  const start = useMutation({
    ...startCodeChecksMutation(),
    onSettled: settled,
  })
  const stop = useMutation({ ...stopCodeChecksMutation(), onSettled: settled })
  const here = running?.session === change.session
  const report = last?.report
  const failure = start.error ?? stop.error

  return (
    <section
      aria-labelledby="checks"
      className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="checks" className="text-lg font-semibold">
          Checks
        </h2>
        {here ? (
          <Button
            size="sm"
            variant="outline"
            disabled={stop.isPending}
            onClick={() => stop.mutate({})}
          >
            Stop the checks
          </Button>
        ) : (
          <Button
            size="sm"
            variant="outline"
            disabled={Boolean(running) || start.isPending}
            onClick={() => start.mutate({ body: { session: change.session } })}
          >
            Run the checks
          </Button>
        )}
      </div>
      <p className="text-sm text-muted-foreground">
        Formatting, lint and tests of what changed, in the coding container. The
        changed code runs there too and could make them pass, so read the
        changes as well. GitHub runs everything again on the pull request, also
        the tests that need a browser, which fail here.
      </p>
      {running ? (
        <p role="status" className="flex items-center gap-2">
          <Spinner />
          {here
            ? (running.progress ?? "Starting")
            : "The checks of another session are running."}
        </p>
      ) : null}
      {failure ? <FieldError>{errorMessage(failure)}</FieldError> : null}
      {!here && last?.message ? (
        <FieldError>The checks didn't finish: {last.message}</FieldError>
      ) : null}
      {!here && report ? (
        <>
          {report.head !== change.head ? (
            <p className="text-warning">
              These ran on another version of the session. Run them again.
            </p>
          ) : report.uncommitted ? (
            <p className="text-warning">
              These also saw changes that aren't committed and won't be sent.
            </p>
          ) : null}
          {report.steps.length ? (
            <ul className="flex flex-col divide-y">
              {report.steps.map((step) => (
                <li key={step.name} className="flex flex-col gap-2 py-2">
                  <div className="flex flex-wrap items-baseline gap-x-3">
                    <span
                      className={
                        step.passed
                          ? "font-medium text-success"
                          : "font-medium text-destructive"
                      }
                    >
                      {step.passed ? "Passed" : "Failed"}
                    </span>
                    <code className="min-w-0 flex-1 text-sm break-words">
                      {step.name}
                    </code>
                    <span className="text-sm text-muted-foreground">
                      {formatDuration(step.seconds * 1000)}
                    </span>
                  </div>
                  {step.output ? (
                    <details>
                      <summary className="cursor-pointer text-sm">
                        What it said last
                      </summary>
                      <pre className="mt-2 max-h-80 overflow-auto rounded-md bg-muted px-3 py-2 font-mono text-xs">
                        {step.output}
                      </pre>
                    </details>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : (
            <p>Nothing that changed has a check.</p>
          )}
        </>
      ) : null}
    </section>
  )
}
