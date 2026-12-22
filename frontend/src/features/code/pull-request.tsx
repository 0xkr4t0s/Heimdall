import * as React from "react"
import { useMutation } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import { openCodePullRequestMutation } from "@/api/gen/@tanstack/react-query.gen"
import type { CodeChangeOut, CodePullRequestOut } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Button, buttonVariants } from "@/components/ui/button"
import { Field, FieldError, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { draft, TEXT_MAX, TITLE_MAX } from "./change"
import { useChecks } from "./checks"
import { webAddress } from "./model"

/** Accepting a change: its words, the operator's yes, and where it went. */
export function PullRequest({ change }: { change: CodeChangeOut }) {
  const { last } = useChecks(change.session)
  const report = last?.report?.head === change.head ? last.report : null
  const words = draft(change, report)
  // Null until the operator changes it.
  const [title, setTitle] = React.useState<string | null>(null)
  const [text, setText] = React.useState<string | null>(null)
  const [read, setRead] = React.useState(false)
  const [asking, setAsking] = React.useState(false)
  const send = useMutation({
    ...openCodePullRequestMutation(),
    onSettled: () => setAsking(false),
  })
  const again = change.branch_state === "sent"
  const label = again ? "Add to the pull request" : "Open a pull request"
  const now = { title: (title ?? words.title).trim(), text: text ?? words.text }

  return (
    <section
      aria-labelledby="pull-request"
      className="flex flex-col gap-4 rounded-xl border bg-card px-5 py-4"
    >
      <h2 id="pull-request" className="text-lg font-semibold">
        {label}
      </h2>
      {send.data?.url ? (
        <Sent sent={send.data} />
      ) : (
        <>
          <p>
            These changes go to the branch{" "}
            <code className="text-sm">{change.branch}</code> of{" "}
            {change.repository}, as one commit by {change.author}, with Claude
            as co-author.{" "}
            {again ? "The branch is there from last time. " : null}
            Nothing is merged, and the Heimdall you are using doesn't change.
          </p>
          <Field>
            <FieldLabel htmlFor="pr-title">Title</FieldLabel>
            <Input
              id="pr-title"
              maxLength={TITLE_MAX}
              value={title ?? words.title}
              onChange={(e) => setTitle(e.target.value)}
            />
          </Field>
          <Field>
            <FieldLabel htmlFor="pr-text">Text</FieldLabel>
            <Textarea
              id="pr-text"
              rows={9}
              maxLength={TEXT_MAX}
              value={text ?? words.text}
              onChange={(e) => setText(e.target.value)}
            />
          </Field>
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              className="size-4 accent-primary"
              checked={read}
              onChange={(e) => setRead(e.target.checked)}
            />
            I have read the changes
          </label>
          {send.isError ? (
            <FieldError>{errorMessage(send.error)}</FieldError>
          ) : null}
          {send.data ? <Sent sent={send.data} /> : null}
          <div>
            <Button
              disabled={!read || !now.title || send.isPending}
              onClick={() => setAsking(true)}
            >
              {send.isPending ? <Spinner /> : null}
              {send.data ? "Try again" : label}
            </Button>
          </div>
        </>
      )}
      <ConfirmDialog
        open={asking}
        onOpenChange={setAsking}
        title={`Send these changes to ${new URL(change.repository).host}?`}
        description={`Everyone who can read ${change.repository} will see them, with the title, the text and ${change.author}. If it is a public repository, that is everyone.`}
        confirmLabel={label}
        pending={send.isPending}
        onConfirm={() =>
          send.mutate({
            body: {
              session: change.session,
              version: change.version,
              ...now,
            },
          })
        }
      />
    </section>
  )
}

/** Where the change went. */
function Sent({ sent }: { sent: CodePullRequestOut }) {
  const url = webAddress(sent.url ?? "")
  const openAt = webAddress(sent.open_at ?? "")
  return (
    <div role="status" className="flex flex-col items-start gap-3">
      {url ? (
        <>
          <p>
            {sent.updated
              ? "The pull request has the changes now."
              : "The pull request is open."}{" "}
            Merge it on GitHub once its checks have passed.
          </p>
          <External href={url.href}>See the pull request</External>
        </>
      ) : (
        <>
          <p className="text-warning">
            The branch {sent.branch} is there, but no pull request was opened:{" "}
            {sent.problem}
          </p>
          {openAt ? (
            <External href={openAt.href}>Open it on GitHub yourself</External>
          ) : null}
        </>
      )}
    </div>
  )
}

function External({ href, children }: { href: string; children: string }) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      className={buttonVariants({ variant: "outline" })}
    >
      {children}
    </a>
  )
}
