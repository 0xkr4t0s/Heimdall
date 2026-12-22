import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import { reviewCodeChange } from "@/api/gen/sdk.gen"
import type { CodeChangeOut } from "@/api/gen/types.gen"
import { PageHeader } from "@/components/page-header"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Button, buttonVariants } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { AREAS, marked } from "./change"
import { Checks } from "./checks"
import { FileDiff } from "./diff"
import { allVisible } from "./model"
import { PullRequest } from "./pull-request"

/** AI-016, card K3: reading what a coding session changed, and sending it as a pull request. */
export function ChangesPage({ session }: { session: string }) {
  // Only when asked: what is on the screen must stay what is sent.
  const change = useQuery({
    queryKey: ["code-change", session],
    queryFn: async ({ signal }) =>
      (
        await reviewCodeChange({
          body: { session },
          signal,
          throwOnError: true,
        })
      ).data,
    staleTime: Infinity,
    gcTime: 0,
    retry: false,
  })

  return (
    <>
      <PageHeader
        title="Review changes"
        description={`What Claude Code committed in session ${session}.`}
        actions={
          <>
            <Link to="/code" className={buttonVariants({ variant: "ghost" })}>
              Back to Code
            </Link>
            <Button
              variant="outline"
              disabled={change.isFetching}
              onClick={() => void change.refetch()}
            >
              Look again
            </Button>
          </>
        }
      />
      <div className="flex w-full max-w-[1360px] flex-col gap-5 px-6 py-7 md:px-10">
        {change.isFetching ? (
          <p role="status" className="flex items-center gap-2">
            <Spinner />
            Comparing the session with the repository. The first time takes a
            few minutes.
          </p>
        ) : change.isError ? (
          <p className="text-destructive">{errorMessage(change.error)}</p>
        ) : change.data ? (
          <Change change={change.data} />
        ) : null}
      </div>
    </>
  )
}

const fileId = (index: number) => `file-${index}`

function Change({ change }: { change: CodeChangeOut }) {
  const { files, problems, uncommitted } = change
  const areas = marked(files)
  const lines = (what: "added" | "removed") =>
    files.reduce((sum, file) => sum + file[what], 0)
  const unshown = files.filter((file) => file.unshown).length

  return (
    <>
      {uncommitted.length ? (
        <Alert>
          <AlertTitle>Some changes aren't committed</AlertTitle>
          <AlertDescription>
            They aren't part of this. If they belong to it, ask Claude Code to
            commit them and look again:{" "}
            <span className="font-mono text-sm break-all">
              {uncommitted.map(allVisible).join(", ")}
            </span>
          </AlertDescription>
        </Alert>
      ) : null}
      {!files.length ? (
        <p>This session has nothing committed that isn't in the repository.</p>
      ) : (
        <>
          {problems.length || change.holds_secret ? (
            <Alert variant="destructive">
              <AlertTitle>These changes can't be sent</AlertTitle>
              <AlertDescription>
                <ul className="list-disc pl-4">
                  {change.holds_secret ? (
                    <li>One of Heimdall's own keys is in them.</li>
                  ) : null}
                  {problems.map((problem) => (
                    <li key={problem}>{problem}</li>
                  ))}
                </ul>
              </AlertDescription>
            </Alert>
          ) : null}
          <p>
            {files.length === 1 ? "1 file" : `${files.length} files`},{" "}
            {lines("added")} lines added and {lines("removed")} removed, on top
            of <code className="text-sm">{change.base.slice(0, 9)}</code> of{" "}
            {change.target}. A file that moved is shown as deleted and new.
            {unshown
              ? ` ${unshown === 1 ? "1 file" : `${unshown} files`} can't be shown here.`
              : null}
          </p>
          {areas.length ? (
            <section
              aria-labelledby="closer"
              className="flex flex-col gap-3 rounded-xl border border-warning-border bg-warning-muted px-5 py-4"
            >
              <h2 id="closer" className="text-lg font-semibold">
                Look closely at these
              </h2>
              <ul className="flex flex-col gap-2">
                {areas.map(([area, inside]) => (
                  <li key={area}>
                    <strong className="font-medium">{AREAS[area].label}</strong>
                    : {AREAS[area].look}.
                    <span className="flex flex-wrap gap-x-4 font-mono text-sm">
                      {inside.map((file) => (
                        <a
                          key={file.path}
                          href={`#${fileId(files.indexOf(file))}`}
                          className="break-all underline underline-offset-3"
                        >
                          {allVisible(file.path)}
                        </a>
                      ))}
                    </span>
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
          <Checks change={change} />
          <section aria-label="Files" className="flex flex-col gap-3">
            {files.map((file, i) => (
              <FileDiff key={file.path} id={fileId(i)} file={file} />
            ))}
          </section>
          {problems.length || change.holds_secret ? null : (
            <PullRequest change={change} />
          )}
        </>
      )}
    </>
  )
}
