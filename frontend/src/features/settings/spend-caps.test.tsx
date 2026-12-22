import { screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { AiUsageOut } from "@/api/gen/types.gen"
import { aiUsage, api, makeCase, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const used = { ...aiUsage.day, calls: 4, hosted_tokens: 12400, cost_usd: 0.42 }

describe("AI spend caps in Settings (AI-011)", () => {
  it("shows today's use and saves caps with the model's price", async () => {
    let sent: unknown = null
    server.use(
      http.get(api("/ai/usage"), () =>
        HttpResponse.json({ ...aiUsage, day: used })
      ),
      http.put(api("/ai/spend-limits"), async ({ request }) => {
        sent = await request.json()
        const next: AiUsageOut = {
          ...aiUsage,
          day: used,
          limits: sent as AiUsageOut["limits"],
          limits_source: "settings",
        }
        return HttpResponse.json(next)
      })
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    expect(
      await screen.findByText(/Today, all cases: 12,400 tokens · \$0\.42/)
    ).toBeInTheDocument()
    await user.type(screen.getByLabelText("Tokens per day"), "2,000,000")
    await user.type(screen.getByLabelText("US dollars per case"), "5")
    await user.type(
      screen.getByLabelText("claude-opus-5-6 input, $ per million tokens"),
      "4"
    )
    await user.click(screen.getByRole("button", { name: "Save caps" }))
    expect(
      await screen.findByText("Give both prices, or neither.")
    ).toBeInTheDocument()
    expect(sent).toBeNull()
    await user.type(
      screen.getByLabelText("claude-opus-5-6 output, $ per million tokens"),
      "20"
    )
    await user.click(screen.getByRole("button", { name: "Save caps" }))
    await waitFor(() =>
      expect(sent).toEqual({
        case_tokens: null,
        day_tokens: 2000000,
        case_usd: 5,
        day_usd: null,
        prices: { "claude-opus-5-6": { input: 4, output: 20 } },
      })
    )
    expect(
      await screen.findByText(
        /Today, all cases: 12,400 of 2,000,000 tokens · \$0\.42/
      )
    ).toBeInTheDocument()
    expect(
      screen.getByRole("button", { name: "Use the environment's" })
    ).toBeInTheDocument()
  })

  it("says on the case when a cap stops AI runs", async () => {
    server.use(
      http.get(api("/cases/:id/ai/usage"), () =>
        HttpResponse.json({
          ...aiUsage,
          limits: { ...aiUsage.limits, case_tokens: 10000 },
          case: used,
          day: used,
          blocked:
            "the AI token cap for this case is reached: 12,400 of 10,000 tokens used",
        })
      )
    )
    await renderApp(`/cases/${makeCase().id}`)
    expect(
      await screen.findByText(/AI use in this case: 12,400 of 10,000 tokens/)
    ).toBeInTheDocument()
    expect(screen.getByRole("alert")).toHaveTextContent(
      "AI runs are stopped: the AI token cap for this case is reached"
    )
    expect(
      screen.getByRole("progressbar", {
        name: "Share of the case's AI cap used",
      })
    ).toHaveAttribute("aria-valuenow", "100")
  })
})
