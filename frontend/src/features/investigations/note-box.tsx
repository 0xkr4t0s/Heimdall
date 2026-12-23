import * as React from "react"

import {
  addFeedbackMutation,
  nextRoundMutation,
  resumeAgentMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseInvestigationView } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Textarea } from "@/components/ui/textarea"
import { useGeointMutation } from "@/features/geolocate/parts"

/** The agent hears a note with the next answer it gets. One that waits only hears it once it goes on,
 * so sending can also let it. */
export function NoteBox({
  investigation: inv,
  goOn,
  text,
  onText,
  ref,
}: {
  investigation: CaseInvestigationView
  /** How it can go on now, when it isn't at work. */
  goOn: "resume" | "next" | null
  text: string
  onText: (text: string) => void
  ref: React.Ref<HTMLTextAreaElement>
}) {
  const id = React.useId()
  const path = { investigation_id: inv.id }
  const add = useGeointMutation(inv.id, addFeedbackMutation(), () => onText(""))
  const resume = useGeointMutation(inv.id, resumeAgentMutation())
  const next = useGeointMutation(inv.id, nextRoundMutation())
  const pending = add.isPending || resume.isPending || next.isPending
  const note = text.trim()
  const send = (andGoOn: boolean) => {
    if (!note || pending) return
    add.mutate(
      { path, body: { text: note } },
      {
        onSuccess: () => {
          if (andGoOn && goOn)
            (goOn === "resume" ? resume : next).mutate({ path })
        },
      }
    )
  }
  return (
    <form
      aria-label="Tell it something"
      className="flex flex-col gap-1.5"
      onSubmit={(e) => {
        e.preventDefault()
        send(goOn !== null)
      }}
    >
      <label htmlFor={id} className="text-sm text-text-secondary">
        {goOn
          ? "Tell it something. It reads this once it goes on."
          : "Tell it something. It reads this before its next step."}
      </label>
      <div className="flex flex-wrap items-end gap-2">
        <Textarea
          id={id}
          ref={ref}
          rows={1}
          maxLength={4000}
          value={text}
          placeholder="Leave out the parked domains."
          className="min-h-9 min-w-[14rem] flex-1 resize-none bg-card"
          onChange={(e) => onText(e.target.value)}
          onKeyDown={(e) => {
            // While a word is being composed, Enter picks it.
            if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing)
              return
            e.preventDefault()
            e.currentTarget.form?.requestSubmit()
          }}
        />
        <Button type="submit" className="h-9" disabled={!note || pending}>
          {goOn ? "Send and go on" : "Send"}
        </Button>
        {goOn ? (
          <Button
            type="button"
            variant="outline"
            className="h-9"
            disabled={!note || pending}
            onClick={() => send(false)}
          >
            Only send
          </Button>
        ) : null}
      </div>
    </form>
  )
}
