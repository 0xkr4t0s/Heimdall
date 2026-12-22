import {
  releaseHeldCallsMutation,
  resumeAgentMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { InvestigationView } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  agentControls,
  describeInput,
  inputEvidence,
  type PrivateValue,
  runningCalls,
  toolName,
} from "./agent"
import { evidenceUrl } from "./model"
import { useGeointMutation } from "./parts"

// AI-013, 06 §10: a call whose input holds something of the case waits here, whatever talked the
// agent into it. The operator lets each one go, or goes on without them.

const KIND: Record<PrivateValue["kind"], string> = {
  name: "Name",
  address: "Address",
  contact: "Contact",
  number: "Number",
  note: "From a note",
  evidence: "Evidence",
}

function what(value: PrivateValue): string {
  return value.kind === "evidence"
    ? "a file that isn't part of this investigation"
    : value.value
}

export function PrivateCalls({
  investigation: inv,
  toolTitles,
}: {
  investigation: InvestigationView
  toolTitles: Record<string, string>
}) {
  const path = { investigation_id: inv.id }
  const release = useGeointMutation(inv.id, releaseHeldCallsMutation())
  const goOn = useGeointMutation(inv.id, resumeAgentMutation())
  const pending = release.isPending || goOn.isPending
  const { privateCalls: calls, held } = agentControls(inv)
  // The approval for outside tools comes first; it has a prompt of its own.
  if (!calls.length || held.length) return null
  const running = runningCalls(inv.agent)
  const it = calls.length === 1 ? "it" : "them"

  return (
    <section
      aria-label="Private details"
      className="flex max-h-[55%] shrink-0 flex-col gap-2.5 border-b border-warning-border bg-warning-muted p-3"
    >
      <h3 className="text-base font-semibold">
        Send private details of the case?
      </h3>
      <p className="text-sm text-text-secondary">
        This is on record in the case and would go to a service on the internet.
        A page the agent read may have led it there.
      </p>
      <ul
        aria-label="Calls with private details"
        className="flex min-h-0 flex-col gap-2 overflow-y-auto"
      >
        {calls.map((call) => (
          <li
            key={call.id}
            className="flex gap-2.5 rounded-lg border bg-card p-2.5"
          >
            {inputEvidence(call.input).map((sha) => (
              <img
                key={sha}
                src={evidenceUrl(sha, inv.case_id)}
                alt="Picture this call sends"
                className="size-14 shrink-0 rounded-md bg-media object-contain"
              />
            ))}
            <div className="flex min-w-0 flex-1 flex-col gap-0.5 text-sm">
              <span className="font-medium">
                {toolName(call.tool, toolTitles)}
              </span>
              <ul className="flex flex-col">
                {(call.private ?? []).map((v) => (
                  <li
                    key={`${v.kind} ${v.value} ${v.field}`}
                    className="break-words"
                  >
                    {KIND[v.kind]}: {what(v)}
                  </li>
                ))}
              </ul>
              {call.reason ? (
                <span className="text-text-secondary">{call.reason}</span>
              ) : null}
              <span className="text-xs break-words text-muted-foreground">
                {describeInput(call.input).join(" · ")}
              </span>
            </div>
            <Button
              size="sm"
              variant="outline"
              className="self-center"
              disabled={pending}
              aria-label={`Send it with ${toolName(call.tool, toolTitles)}`}
              onClick={() =>
                release.mutate({ path, body: { calls: [call.id] } })
              }
            >
              Send it
            </Button>
          </li>
        ))}
      </ul>
      <p className="text-sm text-text-secondary">
        What you send may go to the same tool again without asking.
      </p>
      <div>
        <Button
          size="sm"
          disabled={pending || running.length > 0}
          onClick={() => goOn.mutate({ path })}
        >
          Go on without {it}
        </Button>
      </div>
      {running.length ? (
        <p className="text-xs text-text-secondary">
          Going on without {it} is possible once{" "}
          {running.map((c) => toolName(c.tool, toolTitles)).join(", ")} has
          finished.
        </p>
      ) : null}
    </section>
  )
}
