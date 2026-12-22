import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  checkHelperMutation,
  disconnectHelperMutation,
  getHelperOptions,
  getHelperQueryKey,
  startHelperPairingMutation,
  stopHelperPairingMutation,
  testHelperMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  HelperOut,
  HelperPaired,
  HelperStatus,
  HelperTest,
} from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Button } from "@/components/ui/button"
import { Field, FieldError, FieldLabel } from "@/components/ui/field"
import {
  InputOTP,
  InputOTPGroup,
  InputOTPSlot,
} from "@/components/ui/input-otp"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { formatTime } from "@/lib/format"

/** How often to look: often while the operator waits for something to happen on their computer. */
function lookAgain(helper: HelperOut | undefined): number {
  if (helper?.pairing_expires_at) return 2_000
  return helper?.paired && !helper.connected ? 5_000 : 30_000
}

/** NFR-013, ADR-0062: the program on the operator's computer that starts containers for Heimdall. */
export function LocalHelperSection() {
  const helper = useQuery({
    ...getHelperOptions(),
    refetchInterval: (query) => lookAgain(query.state.data),
  })
  return (
    <section
      aria-labelledby="local-helper"
      className="mt-6 flex flex-col gap-4 rounded-xl border bg-card p-6"
    >
      <h2 id="local-helper" className="text-lg font-semibold">
        Local helper
      </h2>
      <p className="text-muted-foreground">
        A small program on this computer that starts sealed containers for
        Heimdall. It does a fixed list of things and nothing else, and its
        limits are set on this computer, where Heimdall can't change them.
      </p>
      {helper.data ? (
        <>
          {helper.data.problem ? (
            <p className="text-destructive">{helper.data.problem}</p>
          ) : null}
          {helper.data.paired ? (
            <Paired helper={helper.data} paired={helper.data.paired} />
          ) : helper.data.problem ? null : (
            <Unpaired helper={helper.data} />
          )}
        </>
      ) : helper.isError ? (
        <p className="text-destructive">Couldn't load the local helper.</p>
      ) : (
        <Skeleton className="h-12" />
      )}
    </section>
  )
}

function Command({ children }: { children: string }) {
  return (
    <pre className="overflow-x-auto rounded-md bg-muted px-3 py-2 font-mono text-sm">
      <code>{children}</code>
    </pre>
  )
}

function Unpaired({ helper }: { helper: HelperOut }) {
  const queryClient = useQueryClient()
  const [asking, setAsking] = React.useState(false)
  const [totp, setTotp] = React.useState("")
  const start = useMutation({
    ...startHelperPairingMutation(),
    onSuccess: (pairing) => {
      setAsking(false)
      queryClient.setQueryData<HelperOut>(
        getHelperQueryKey(),
        (old) => old && { ...old, pairing_expires_at: pairing.expires_at }
      )
    },
    onSettled: () => setTotp(""),
  })
  const stop = useMutation({
    ...stopHelperPairingMutation(),
    onSuccess: () => {
      start.reset() // drop the code from the mutation cache
      void queryClient.invalidateQueries({ queryKey: getHelperQueryKey() })
    },
  })

  if (start.data && helper.pairing_expires_at) {
    return (
      <div className="flex flex-col gap-3 border-t pt-4">
        <p>
          On this computer, run the command below and give it this code. It
          works once, until {formatTime(start.data.expires_at).text}.
        </p>
        <p
          aria-label="Pairing code"
          className="font-mono text-xl font-semibold tracking-wide select-all"
        >
          {start.data.code}
        </p>
        <Command>heimdall-helper pair</Command>
        <p className="flex items-center gap-2 text-muted-foreground">
          <Spinner /> Waiting for the helper.
        </p>
        <div>
          <Button
            variant="outline"
            disabled={stop.isPending}
            onClick={() => stop.mutate({})}
          >
            Cancel pairing
          </Button>
        </div>
        {stop.isError ? (
          <FieldError>{errorMessage(stop.error)}</FieldError>
        ) : null}
      </div>
    )
  }

  return (
    <div className="flex flex-col gap-3 border-t pt-4">
      {start.data ? (
        <p role="status">The pairing code has expired. Get a new one.</p>
      ) : (
        <p>No helper is paired. Install it from Heimdall's folder first:</p>
      )}
      <Command>cargo install --path tools/helper --locked</Command>
      {asking ? (
        <form
          className="flex flex-col gap-3"
          onSubmit={(event) => {
            event.preventDefault()
            start.mutate({ body: { totp } })
          }}
        >
          <Field data-invalid={start.isError || undefined}>
            <FieldLabel htmlFor="helper-totp">Authenticator code</FieldLabel>
            <InputOTP
              id="helper-totp"
              maxLength={6}
              value={totp}
              onChange={setTotp}
              autoComplete="one-time-code"
              autoFocus
            >
              <InputOTPGroup>
                {Array.from({ length: 6 }, (_, index) => (
                  <InputOTPSlot key={index} index={index} />
                ))}
              </InputOTPGroup>
            </InputOTP>
            {start.isError ? (
              <FieldError>{errorMessage(start.error)}</FieldError>
            ) : null}
          </Field>
          <div className="flex flex-wrap gap-2">
            <Button type="submit" disabled={start.isPending || totp.length < 6}>
              Get a pairing code
            </Button>
            <Button
              type="button"
              variant="ghost"
              onClick={() => {
                setAsking(false)
                setTotp("")
                start.reset()
              }}
            >
              Cancel
            </Button>
          </div>
        </form>
      ) : (
        <div>
          <Button variant="outline" onClick={() => setAsking(true)}>
            Pair a helper
          </Button>
        </div>
      )}
    </div>
  )
}

function Paired({
  helper,
  paired,
}: {
  helper: HelperOut
  paired: HelperPaired
}) {
  const queryClient = useQueryClient()
  const [confirming, setConfirming] = React.useState(false)
  const check = useMutation(checkHelperMutation())
  const test = useMutation(testHelperMutation())
  const disconnect = useMutation({
    ...disconnectHelperMutation(),
    onSettled: () => {
      setConfirming(false)
      return queryClient.invalidateQueries({ queryKey: getHelperQueryKey() })
    },
  })
  const seen = paired.last_connected_at
  return (
    <div className="flex flex-col gap-4 border-t pt-4">
      <dl className="grid gap-4 sm:grid-cols-2">
        <div className="flex flex-col gap-1">
          <dt className="font-medium">{paired.name}</dt>
          <dd className="text-muted-foreground">
            <span className={helper.connected ? "text-success" : undefined}>
              {helper.connected ? "Connected" : "Not connected"}
            </span>
            {!helper.connected && seen
              ? ` · last connected ${formatTime(seen).text}`
              : null}
          </dd>
        </div>
        <div className="flex flex-col gap-1">
          <dt className="font-medium">Version</dt>
          <dd className="text-muted-foreground">
            {paired.version} on {paired.platform}
          </dd>
        </div>
      </dl>
      {helper.connected ? null : (
        <>
          <p>Start the helper on that computer:</p>
          <Command>heimdall-helper run</Command>
        </>
      )}
      <div className="flex flex-wrap gap-2">
        {helper.connected ? (
          <>
            {helper.actions.includes("status") ? (
              <Button
                variant="outline"
                disabled={check.isPending}
                onClick={() => check.mutate({})}
              >
                {check.isPending ? <Spinner /> : null}
                Check Docker and limits
              </Button>
            ) : null}
            {helper.actions.includes("test_container") ? (
              <Button
                variant="outline"
                disabled={test.isPending}
                onClick={() => test.mutate({})}
              >
                {test.isPending ? <Spinner /> : null}
                Test a sealed container
              </Button>
            ) : null}
          </>
        ) : null}
        <Button variant="outline" onClick={() => setConfirming(true)}>
          Disconnect
        </Button>
      </div>
      {check.isError ? (
        <FieldError>{errorMessage(check.error)}</FieldError>
      ) : null}
      {check.data ? <Status status={check.data} /> : null}
      {test.isPending ? (
        <p role="status" className="text-muted-foreground">
          Testing. The first time takes a few minutes, because the helper builds
          its containers.
        </p>
      ) : null}
      {test.isError ? (
        <FieldError>{errorMessage(test.error)}</FieldError>
      ) : null}
      {test.data ? <TestResult result={test.data} /> : null}
      {disconnect.isError ? (
        <FieldError>{errorMessage(disconnect.error)}</FieldError>
      ) : null}
      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        title="Disconnect the local helper?"
        description="Heimdall and the helper forget each other's keys, and whatever the helper is doing stops. To use it again, pair it with a new code."
        confirmLabel="Disconnect"
        pending={disconnect.isPending}
        onConfirm={() => disconnect.mutate({})}
      />
    </div>
  )
}

function Status({ status }: { status: HelperStatus }) {
  const { limits } = status
  return (
    <div role="status" className="flex flex-col gap-1">
      {status.docker_problem ? (
        <p className="text-destructive">{status.docker_problem}</p>
      ) : (
        <p>
          Docker {status.docker_version} is running, with {status.containers} of
          the helper's containers.
        </p>
      )}
      <p className="text-muted-foreground">
        Each container gets at most {limits.memory_mb} MB of memory,{" "}
        {limits.cpus} processors, {limits.processes} processes,{" "}
        {limits.scratch_mb} MB to write and {Math.ceil(limits.timeout_s / 60)}{" "}
        minutes; {limits.at_once} at once.
      </p>
    </div>
  )
}

function TestResult({ result }: { result: HelperTest }) {
  return (
    <div role="status" className="flex flex-col gap-2">
      <p className={result.sealed ? "text-success" : "text-destructive"}>
        {result.sealed
          ? "The container was sealed."
          : "The container wasn't sealed. Disconnect the helper until this is fixed."}
      </p>
      <ul className="flex flex-col gap-1">
        {result.checks.map((check) => (
          <li
            key={check.name}
            className={
              check.held ? "text-muted-foreground" : "text-destructive"
            }
          >
            {check.held ? "Holds" : "Fails"} · {check.name}
          </li>
        ))}
      </ul>
    </div>
  )
}
