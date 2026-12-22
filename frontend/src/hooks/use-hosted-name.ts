import { useQuery } from "@tanstack/react-query"

import { getAiPlansOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { AiPlan } from "@/api/gen/types.gen"

/** The plan as the interface names it. */
export function planLabel(plan: Pick<AiPlan, "id" | "name">) {
  return plan.id === "chatgpt" ? "ChatGPT plan" : plan.name
}

/** AI-014: what a case set to `hosted` runs on, the Claude API or the plan chosen in Settings. */
export function useHostedName(): string {
  const { data } = useQuery(getAiPlansOptions())
  if (!data || data.choice_problem) return "Hosted model"
  const chosen = data.plans.find((p) => p.id === data.choice?.plan)
  return chosen ? planLabel(chosen) : "Claude API"
}
