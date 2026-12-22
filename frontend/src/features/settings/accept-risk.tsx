import type { AiPlan } from "@/api/gen/types.gen"
import { Field, FieldLabel } from "@/components/ui/field"
import { Switch } from "@/components/ui/switch"

/** Comes before connecting a plan whose provider doesn't clearly allow this use. */
export function AcceptRisk({
  plan,
  checked,
  onChange,
}: {
  plan: AiPlan
  checked: boolean
  onChange: (checked: boolean) => void
}) {
  const id = `plan-accept-${plan.id}`
  return (
    <Field orientation="horizontal">
      <Switch id={id} checked={checked} onCheckedChange={onChange} />
      <FieldLabel htmlFor={id} className="font-normal">
        {plan.standing === "ruled_out"
          ? `Use it anyway. ${plan.company} may limit or close my account.`
          : `I've read what ${plan.company} says and want to use my plan here.`}
      </FieldLabel>
    </Field>
  )
}
