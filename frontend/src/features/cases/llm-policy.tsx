import { useMutation, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  getCaseQueryKey,
  updateCaseMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseOut } from "@/api/gen/types.gen"
import {
  Field,
  FieldDescription,
  FieldLabel,
  FieldLegend,
  FieldSet,
} from "@/components/ui/field"
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group"
import { useHostedName } from "@/hooks/use-hosted-name"

type LlmPolicy = CaseOut["llm_policy"]

const OPTIONS: { value: LlmPolicy; label?: string }[] = [
  { value: "hosted" },
  { value: "local_only", label: "Local model only" },
  { value: "disabled", label: "Off" },
]

// AI-006, ADR-0010: which LLM may see this case's material. AI tasks follow it strictly.
export function LlmPolicyField({ kase }: { kase: CaseOut }) {
  const queryClient = useQueryClient()
  const hostedName = useHostedName()
  const save = useMutation({
    ...updateCaseMutation(),
    onSuccess: (c) =>
      queryClient.setQueryData(getCaseQueryKey({ path: { case_id: c.id } }), c),
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <FieldSet>
      <FieldLegend variant="label">AI for this case</FieldLegend>
      <FieldDescription>
        Sensitive material can stay on your own hardware.
      </FieldDescription>
      <RadioGroup
        name="llm_policy"
        value={kase.llm_policy}
        disabled={save.isPending}
        onValueChange={(next) =>
          save.mutate({
            path: { case_id: kase.id },
            body: { llm_policy: next as LlmPolicy },
          })
        }
        className="gap-1.5"
      >
        {OPTIONS.map((o) => {
          const id = `llm-policy-${o.value}`
          return (
            <Field key={o.value} orientation="horizontal">
              <RadioGroupItem id={id} value={o.value} />
              <FieldLabel htmlFor={id} className="font-normal">
                {o.label ?? hostedName}
              </FieldLabel>
            </Field>
          )
        })}
      </RadioGroup>
    </FieldSet>
  )
}
