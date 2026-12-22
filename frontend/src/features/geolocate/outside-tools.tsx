import {
  allowOutsideToolsMutation,
  resumeAgentMutation,
  withdrawOutsideToolsMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  CaseOut,
  InvestigationView,
  ToolCall,
  ToolOffer,
} from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import {
  agentControls,
  describeInput,
  FINAL_STATUS,
  inputEvidence,
  runningCalls,
  toolName,
} from "./agent"
import { evidenceUrl } from "./model"
import { useGeointMutation } from "./parts"

// GEO-014, 13 §6: outside tools send something from the case to a service on the internet. The
// agent asks once per investigation, naming what it wants to run; the operator can take it back.

export function OutsideTools({
  investigation: inv,
  kase,
  offers,
  toolTitles,
}: {
  investigation: InvestigationView
  kase: CaseOut | undefined
  offers: ToolOffer[]
  toolTitles: Record<string, string>
}) {
  const path = { investigation_id: inv.id }
  const allow = useGeointMutation(inv.id, allowOutsideToolsMutation())
  const withdraw = useGeointMutation(inv.id, withdrawOutsideToolsMutation())
  const goOn = useGeointMutation(inv.id, resumeAgentMutation())
  const pending = allow.isPending || withdraw.isPending || goOn.isPending
  if (FINAL_STATUS.has(inv.status)) return null

  const { held } = agentControls(inv)
  const outside = offers.filter((o) => o.approval !== "auto")
  const answer = inv.agent?.outside_tools ?? "ask"
  // The runtime goes on without the held calls only once nothing else of the round runs.
  const running = runningCalls(inv.agent)
  const canGoOn = inv.status === "waiting" || inv.agent?.paused

  if (held.length)
    return (
      <section
        aria-label="Allow outside tools"
        className="flex max-h-[55%] shrink-0 flex-col gap-2.5 overflow-y-auto border-b border-warning-border bg-warning-muted p-3"
      >
        <h3 className="text-base font-semibold">
          Allow outside tools for this investigation?
        </h3>
        <p className="text-sm text-text-secondary">
          The agent wants to run{" "}
          {held.length === 1 ? "a tool that sends" : "tools that send"} this to
          services on the internet:
        </p>
        <HeldCalls calls={held} caseId={inv.case_id} toolTitles={toolTitles} />
        <p className="text-sm text-text-secondary">
          Allowing holds for the rest of this investigation, without asking
          again{outside.length ? ", for these tools: " : "."}
          {outside.length ? `${outside.map((o) => o.title).join(", ")}. ` : " "}
          You can withdraw it at any time.
        </p>
        <div className="flex flex-wrap gap-2">
          <Button
            size="sm"
            disabled={pending}
            onClick={() => allow.mutate({ path })}
          >
            Allow outside tools
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={pending || !canGoOn}
            onClick={() => goOn.mutate({ path })}
          >
            Go on without them
          </Button>
        </div>
        {!canGoOn && running.length ? (
          <p className="text-xs text-text-secondary">
            Going on without them is possible once{" "}
            {running.map((c) => toolName(c.tool, toolTitles)).join(", ")} has
            finished.
          </p>
        ) : null}
      </section>
    )

  return (
    <div className="flex flex-wrap items-center gap-2 border-b bg-card px-3 py-1.5 text-xs text-muted-foreground">
      {answer === "allowed" ? (
        <>
          <span className="flex-1">
            Outside tools allowed
            {inv.agent?.outside_tools_allowed_at ? (
              <>
                {" "}
                since <Time value={inv.agent.outside_tools_allowed_at} />
              </>
            ) : null}
          </span>
          <Button
            size="xs"
            variant="outline"
            disabled={pending}
            onClick={() => withdraw.mutate({ path })}
          >
            Withdraw
          </Button>
        </>
      ) : kase && !kase.noisy_actions ? (
        <span>
          Outside tools are off: this case doesn't allow noisy actions.
        </span>
      ) : (
        <>
          <span className="flex-1">
            {answer === "declined"
              ? "The agent works without outside tools."
              : "The agent asks before it first uses an outside tool."}
          </span>
          {answer === "declined" ? (
            <Button
              size="xs"
              variant="outline"
              disabled={pending}
              onClick={() => allow.mutate({ path })}
            >
              Allow outside tools
            </Button>
          ) : null}
        </>
      )}
    </div>
  )
}

/** What each call that waits for the answer would send, with its picture. */
export function HeldCalls({
  calls,
  caseId,
  toolTitles,
}: {
  calls: ToolCall[]
  caseId: string
  toolTitles: Record<string, string>
}) {
  return (
    <ul aria-label="Waiting calls" className="flex flex-col gap-2">
      {calls.map((call) => (
        <li
          key={call.id}
          className="flex gap-2.5 rounded-lg border bg-card p-2.5"
        >
          {inputEvidence(call.input).map((sha) => (
            <img
              key={sha}
              src={evidenceUrl(sha, caseId)}
              alt="Picture this call sends"
              className="size-14 shrink-0 rounded-md bg-media object-contain"
            />
          ))}
          <div className="flex min-w-0 flex-col gap-0.5 text-sm">
            <span className="font-medium">
              {toolName(call.tool, toolTitles)}
            </span>
            {call.reason ? <span>{call.reason}</span> : null}
            <span className="text-xs break-words text-muted-foreground">
              {describeInput(call.input).join(" · ")}
            </span>
          </div>
        </li>
      ))}
    </ul>
  )
}
