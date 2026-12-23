import type { CaseInvestigationView } from "@/api/gen/types.gen"
import { dollars } from "@/features/geolocate/agent"
import { count, listed } from "@/features/inbox/model"
import { useHostedName } from "@/hooks/use-hosted-name"
import { modelGot, type Sent } from "./model"

const ASKED_SHOWN = 3

/** What of the case left the machine, as far as the trail and the ledger hold it. */
export function WhatLeft({
  sent,
  spent,
  whole,
  toolName,
}: {
  sent: Sent
  /** Dollars, from the ledger; undefined until it is read. */
  spent: number | undefined
  /** The whole trail is loaded. */
  whole: boolean
  toolName: (tool: string) => string
}) {
  const model = useHostedName()
  return (
    <section aria-label="What left this machine" className="flex flex-col">
      <h2 className="text-base font-semibold">What left this machine</h2>
      <p className="pb-3 text-sm text-text-secondary">
        As far as this investigation's own record and the cost ledger hold it.
        {whole ? "" : " Its earlier steps aren't counted here."}
      </p>
      <ul className="flex flex-col">
        <Row
          name={model}
          amount={[
            count(sent.answers, "answer"),
            spent === undefined ? null : dollars.format(spent),
          ]
            .filter(Boolean)
            .join(", ")}
        >
          {sent.answers ? modelGot(sent) : "Nothing yet"}
        </Row>
        {sent.services.map((s) => (
          <Row
            key={s.tool}
            name={toolName(s.tool)}
            amount={count(s.calls, "call")}
          >
            <Asked asked={s.asked} />
          </Row>
        ))}
      </ul>
      <p className="border-t pt-2.5 text-sm text-text-secondary">
        {sent.files.length
          ? `${count(sent.files.length, "file")} of the case went to these tools.`
          : sent.services.length
            ? "No file of the case went to these tools."
            : "No lookup has gone out."}
        {sent.local.length
          ? ` ${listed(sent.local.map(toolName))} ran on this machine.`
          : ""}
      </p>
    </section>
  )
}

function Row({
  name,
  amount,
  children,
}: {
  name: string
  amount: string
  children: React.ReactNode
}) {
  return (
    <li className="flex flex-col gap-0.5 border-t py-2.5">
      <div className="flex items-baseline justify-between gap-3">
        <span className="min-w-0 font-medium break-words">{name}</span>
        <span className="shrink-0 text-sm text-muted-foreground tabular-nums">
          {amount}
        </span>
      </div>
      <div className="text-sm break-words text-text-secondary">{children}</div>
    </li>
  )
}

function Asked({ asked }: { asked: string[] }) {
  const more = asked.slice(ASKED_SHOWN)
  return (
    <>
      <ul>
        {asked.slice(0, ASKED_SHOWN).map((a) => (
          <li key={a}>{a}</li>
        ))}
      </ul>
      {more.length ? (
        <details>
          <summary className="cursor-pointer text-accent-foreground hover:underline">
            {more.length} more
          </summary>
          <ul>
            {more.map((a) => (
              <li key={a}>{a}</li>
            ))}
          </ul>
        </details>
      ) : null}
    </>
  )
}

/** What the agent can't do by itself. */
export function NotAllowed({
  investigation: inv,
  children,
}: {
  investigation: CaseInvestigationView
  /** Where outside tools stand, with the way to change it. */
  children: React.ReactNode
}) {
  return (
    <section
      aria-label="Not allowed in this run"
      className="flex flex-col gap-2"
    >
      <h2 className="text-base font-semibold">Not allowed in this run</h2>
      <p className="text-sm text-text-secondary">
        {inv.agent.plan
          ? "Any tool the plan doesn't name. For another it has to propose a new plan to you."
          : "Every tool, until you approve a plan. It can only look at what the case has."}
      </p>
      {children}
    </section>
  )
}
