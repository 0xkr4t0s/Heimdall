import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  getAiPlansQueryKey,
  getPlanSignInOptions,
  getPlanSignInQueryKey,
  sendPlanSignInCodeMutation,
  signOutOfPlanMutation,
  startPlanSignInMutation,
  stopPlanSignInMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { AiPlan, PlanSignInOpen } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"

import { AcceptRisk } from "./accept-risk"

/** While a sign-in runs on the operator's computer, look for its next step this often. */
const RUNNING_POLL_MS = 2000

/** AI-014: the sign-in under way on the local helper. Heimdall answers from memory. */
export function usePlanSignIn(enabled: boolean) {
  return useQuery({
    ...getPlanSignInOptions(),
    enabled,
    refetchInterval: (query) =>
      query.state.data?.running ? RUNNING_POLL_MS : false,
  })
}

const NOT_READY = {
  not_paired:
    "This plan runs through the local helper, a small program on your computer. Pair it under Local helper on this page first.",
  not_connected:
    "The local helper isn't running. Start it on your computer with heimdall-helper run.",
  outdated:
    "This local helper is too old for subscriptions. Install it again from Heimdall's folder with cargo install --path tools/helper --locked, then start it.",
}

export function HelperPlanSignIn({
  plan,
  onDone,
}: {
  plan: AiPlan
  onDone: () => void
}) {
  const queryClient = useQueryClient()
  const state = usePlanSignIn(true)
  const [accepted, setAccepted] = React.useState(false)
  const asks = plan.standing !== "allowed"
  const lookAgain = () =>
    queryClient.invalidateQueries({ queryKey: getPlanSignInQueryKey() })
  const start = useMutation({
    ...startPlanSignInMutation(),
    onSuccess: (next) => {
      queryClient.setQueryData(getPlanSignInQueryKey(), next)
    },
  })
  const stop = useMutation({
    ...stopPlanSignInMutation(),
    onSuccess: async () => {
      await lookAgain()
      onDone()
    },
  })
  const end =
    state.data?.last_end?.plan === plan.id ? state.data.last_end : null
  const signedIn = end?.signed_in ?? false
  React.useEffect(() => {
    if (signedIn) {
      void queryClient.invalidateQueries({ queryKey: getAiPlansQueryKey() })
    }
  }, [signedIn, queryClient])

  if (!state.data) {
    return state.isError ? (
      <p className="text-destructive">{errorMessage(state.error)}</p>
    ) : null
  }
  const { helper, running } = state.data
  if (running?.plan === plan.id) {
    return (
      <div className="flex flex-col items-start gap-3">
        {running.open ? (
          <NextStep plan={plan} open={running.open} />
        ) : (
          <p role="status">
            {running.progress ??
              "Starting on your computer. The first time takes a few minutes."}
          </p>
        )}
        <Button
          size="sm"
          variant="ghost"
          disabled={stop.isPending}
          onClick={() => stop.mutate({})}
        >
          Cancel sign-in
        </Button>
        {stop.isError ? (
          <p className="text-destructive">{errorMessage(stop.error)}</p>
        ) : null}
      </div>
    )
  }
  if (helper !== "ready") {
    return (
      <div className="flex flex-col items-start gap-3">
        <p>{NOT_READY[helper]}</p>
        <div className="flex gap-2">
          <Button
            size="sm"
            variant="outline"
            disabled={state.isFetching}
            onClick={() => void lookAgain()}
          >
            Check again
          </Button>
          <Button size="sm" variant="ghost" onClick={onDone}>
            Cancel
          </Button>
        </div>
      </div>
    )
  }
  return (
    <div className="flex flex-col items-start gap-3">
      <p className="text-muted-foreground">
        You sign in to {plan.company}'s own program, which runs on your computer
        in a sealed container. The sign-in stays there.
      </p>
      {asks ? (
        <AcceptRisk plan={plan} checked={accepted} onChange={setAccepted} />
      ) : null}
      <div className="flex gap-2">
        <Button
          size="sm"
          disabled={(asks && !accepted) || start.isPending || !!running}
          onClick={() =>
            start.mutate({
              path: { plan: plan.id },
              body: { accept_risk: accepted },
            })
          }
        >
          Sign in to {plan.name}
        </Button>
        <Button size="sm" variant="ghost" onClick={onDone}>
          Cancel
        </Button>
      </div>
      {running ? (
        <p className="text-muted-foreground">
          Another plan's sign-in is under way. Finish or cancel it first.
        </p>
      ) : null}
      {start.isError ? (
        <p className="text-destructive">{errorMessage(start.error)}</p>
      ) : end?.message ? (
        <p className="text-destructive">Couldn't sign in: {end.message}</p>
      ) : null}
    </div>
  )
}

function NextStep({ plan, open }: { plan: AiPlan; open: PlanSignInOpen }) {
  const [code, setCode] = React.useState("")
  const send = useMutation({
    ...sendPlanSignInCodeMutation(),
    onSuccess: () => {
      setCode("")
      send.reset() // a one-time code
    },
  })
  const id = `plan-code-${plan.id}`
  return (
    <>
      <a
        href={open.url}
        target="_blank"
        rel="noreferrer"
        className="underline underline-offset-4"
      >
        Open the {plan.name} sign-in
      </a>
      {open.code ? (
        <p>
          Type this code there: <code className="font-mono">{open.code}</code>
        </p>
      ) : null}
      {open.wants_code ? (
        <form
          className="w-full"
          onSubmit={(event) => {
            event.preventDefault()
            send.mutate({ body: { code: code.trim() } })
          }}
        >
          <Field data-invalid={send.isError || undefined}>
            <FieldLabel htmlFor={id}>Code from the page</FieldLabel>
            <FieldDescription>
              After you sign in, {plan.company} shows a code. Paste it here.
            </FieldDescription>
            <div className="flex flex-wrap gap-2">
              <Input
                id={id}
                autoComplete="off"
                spellCheck={false}
                value={code}
                onChange={(event) => setCode(event.target.value)}
                className="min-w-[240px] flex-1 font-mono"
              />
              <Button
                type="submit"
                variant="outline"
                disabled={!code.trim() || send.isPending}
              >
                Send code
              </Button>
            </div>
            {send.isError ? (
              <FieldError>{errorMessage(send.error)}</FieldError>
            ) : null}
          </Field>
        </form>
      ) : (
        <p role="status" className="text-muted-foreground">
          Waiting for you to finish there.
        </p>
      )}
    </>
  )
}

/** Without a helper only Heimdall forgets a sign-in. `leftBehind` keeps the button that deletes it. */
export function HelperPlanSignOut({
  plan,
  leftBehind,
  onLeftBehind,
}: {
  plan: AiPlan
  leftBehind: boolean
  onLeftBehind: (leftBehind: boolean) => void
}) {
  const queryClient = useQueryClient()
  const signOut = useMutation({
    ...signOutOfPlanMutation(),
    onSuccess: async (out) => {
      onLeftBehind(!out.deleted)
      await Promise.all(
        [getAiPlansQueryKey(), getPlanSignInQueryKey()].map((queryKey) =>
          queryClient.invalidateQueries({ queryKey })
        )
      )
    },
  })
  if (!plan.connected && !leftBehind) return null
  return (
    <>
      <Button
        size="sm"
        variant="outline"
        disabled={signOut.isPending}
        onClick={() => signOut.mutate({ path: { plan: plan.id } })}
      >
        {plan.connected ? "Sign out" : "Delete sign-in"}
      </Button>
      {signOut.isError ? (
        <p className="text-destructive">{errorMessage(signOut.error)}</p>
      ) : null}
    </>
  )
}
