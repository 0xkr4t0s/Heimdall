import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  createMcpTokenMutation,
  getMcpAccessOptions,
  getMcpAccessQueryKey,
  revokeMcpTokenMutation,
  setMcpAccessMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { McpNewToken, McpToken } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Switch } from "@/components/ui/switch"
import { formatTime } from "@/lib/format"

/** CORE-014, ADR-0040: AI assistants outside Heimdall that may use it as an MCP server. */
export function AssistantsSection() {
  const queryClient = useQueryClient()
  const access = useQuery(getMcpAccessOptions())
  const turn = useMutation({
    ...setMcpAccessMutation(),
    onSuccess: (next) => queryClient.setQueryData(getMcpAccessQueryKey(), next),
  })
  return (
    <section
      aria-labelledby="assistants"
      className="mt-6 flex flex-col gap-4 rounded-xl border bg-card p-6"
    >
      <h2 id="assistants" className="text-lg font-semibold">
        AI assistants
      </h2>
      <p className="text-muted-foreground">
        Lets an assistant you already use, such as Claude Code, read your cases
        and start tools. It sees only cases that allow a hosted model, and what
        it reads goes to whoever runs the assistant's model. Every call is in
        the audit log.
      </p>
      {access.data ? (
        <>
          <Field orientation="horizontal">
            <Switch
              id="mcp-enabled"
              checked={access.data.enabled}
              disabled={turn.isPending}
              onCheckedChange={(enabled) => turn.mutate({ body: { enabled } })}
            />
            <FieldContent>
              <FieldLabel htmlFor="mcp-enabled">
                Let assistants connect
              </FieldLabel>
              <FieldDescription>
                {access.data.enabled
                  ? "On, for the tokens below."
                  : "Off. No token works until you turn this on."}
              </FieldDescription>
            </FieldContent>
          </Field>
          {turn.isError ? (
            <FieldError>{errorMessage(turn.error)}</FieldError>
          ) : null}
          <Tokens tokens={access.data.tokens} />
        </>
      ) : access.isError ? (
        <p className="text-destructive">Couldn't load the assistants.</p>
      ) : (
        <Skeleton className="h-12" />
      )}
    </section>
  )
}

function Tokens({ tokens }: { tokens: McpToken[] }) {
  const queryClient = useQueryClient()
  const [name, setName] = React.useState("")
  const [runs, setRuns] = React.useState(false)
  const [revoking, setRevoking] = React.useState<McpToken | null>(null)
  const refresh = () =>
    queryClient.invalidateQueries({ queryKey: getMcpAccessQueryKey() })
  const create = useMutation({
    ...createMcpTokenMutation(),
    onSuccess: () => {
      setName("")
      setRuns(false)
      return refresh()
    },
  })
  const revoke = useMutation({
    ...revokeMcpTokenMutation(),
    onSuccess: (_, { path }) => {
      if (create.data?.id === path.token_id) create.reset()
    },
    onSettled: () => {
      setRevoking(null)
      return refresh()
    },
  })
  return (
    <div className="flex flex-col gap-4 border-t pt-4">
      {tokens.length ? (
        <ul aria-label="Tokens" className="flex flex-col gap-3">
          {tokens.map((token) => (
            <li
              key={token.id}
              className="flex flex-wrap items-center justify-between gap-2"
            >
              <div className="flex min-w-0 flex-col">
                <span className="font-medium break-words">{token.name}</span>
                <span className="text-muted-foreground">
                  {token.runs ? "Reads and starts tools" : "Only reads"} ·{" "}
                  {token.last_used_at
                    ? `last used ${formatTime(token.last_used_at).text}`
                    : "never used"}
                </span>
              </div>
              <Button
                variant="outline"
                aria-label={`Revoke ${token.name}`}
                onClick={() => setRevoking(token)}
              >
                Revoke
              </Button>
            </li>
          ))}
        </ul>
      ) : null}
      {revoke.isError ? (
        <FieldError>{errorMessage(revoke.error)}</FieldError>
      ) : null}
      {create.data ? (
        <NewToken token={create.data} onDone={() => create.reset()} />
      ) : (
        <form
          className="flex flex-col gap-3"
          onSubmit={(event) => {
            event.preventDefault()
            create.mutate({ body: { name, runs } })
          }}
        >
          <Field data-invalid={create.isError || undefined}>
            <FieldLabel htmlFor="mcp-name">New token for</FieldLabel>
            <Input
              id="mcp-name"
              value={name}
              maxLength={60}
              autoComplete="off"
              placeholder="Claude Code on my laptop"
              onChange={(event) => setName(event.target.value)}
              className="max-w-md"
            />
            {create.isError ? (
              <FieldError>{errorMessage(create.error)}</FieldError>
            ) : null}
          </Field>
          <Field orientation="horizontal">
            <Switch id="mcp-runs" checked={runs} onCheckedChange={setRuns} />
            <FieldContent>
              <FieldLabel htmlFor="mcp-runs">May start tools</FieldLabel>
              <FieldDescription>
                Its runs are ordinary jobs, under each case's own limits. Leave
                this off for an assistant that only needs to read.
              </FieldDescription>
            </FieldContent>
          </Field>
          <div>
            <Button
              type="submit"
              variant="outline"
              disabled={!name.trim() || create.isPending}
            >
              Make a token
            </Button>
          </div>
        </form>
      )}
      <ConfirmDialog
        open={revoking !== null}
        onOpenChange={(open) => {
          if (!open) setRevoking(null)
        }}
        title={`Revoke the token of ${revoking?.name ?? ""}?`}
        description="It stops working at once and can't be brought back. Jobs it started go on."
        confirmLabel="Revoke"
        pending={revoke.isPending}
        onConfirm={() => {
          if (revoking) revoke.mutate({ path: { token_id: revoking.id } })
        }}
      />
    </div>
  )
}

/** The only time the token is on screen: it lives in the mutation until the operator is done. */
function NewToken({
  token,
  onDone,
}: {
  token: McpNewToken
  onDone: () => void
}) {
  const url = `${window.location.origin}/api/mcp`
  const line = "overflow-x-auto rounded-md bg-muted px-3 py-2 font-mono text-sm"
  return (
    <div role="status" className="flex flex-col gap-3">
      <p>
        The token for <span className="font-medium">{token.name}</span>. Copy it
        now: Heimdall can't show it again.
      </p>
      <pre aria-label="Token" className={line}>
        <code className="select-all">{token.token}</code>
      </pre>
      <p>For Claude Code, run this in a terminal:</p>
      <pre aria-label="Command" className={line}>
        <code className="select-all">
          {`claude mcp add --transport http heimdall ${url} --header "Authorization: Bearer ${token.token}"`}
        </code>
      </pre>
      <p className="text-muted-foreground">
        Other assistants need the address {url} and the token as a bearer token.
      </p>
      <div>
        <Button variant="outline" onClick={onDone}>
          I've copied it
        </Button>
      </div>
    </div>
  )
}
