import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { AiPlans } from "@/api/gen/types.gen"
import { aiPlans, api, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const withPlan = (id: string, change: Partial<AiPlans["plans"][number]>) => ({
  ...aiPlans,
  plans: aiPlans.plans.map((p) => (p.id === id ? { ...p, ...change } : p)),
})
const row = (name: string) =>
  screen.findByRole("listitem", { name }).then((li) => within(li))

describe("Subscriptions in Settings (AI-014)", () => {
  it("takes a key only once the provider's words are accepted, then a model", async () => {
    const sent: unknown[] = []
    const connected = withPlan("glm", { connected: true, key_hint: "WXYZ" })
    const choice = { plan: "glm", model: "glm-5.4", vision: true }
    server.use(
      http.put(api("/ai/plans/glm/key"), async ({ request }) => {
        sent.push(await request.json())
        return HttpResponse.json(connected)
      }),
      http.get(api("/ai/plans/glm/models"), () =>
        HttpResponse.json({ models: [{ id: "glm-5.4", name: "GLM 5.4" }] })
      ),
      http.put(api("/ai/plan-choice"), async ({ request }) => {
        sent.push(await request.json())
        return HttpResponse.json({ ...connected, choice })
      })
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    const glm = await row("GLM Coding Plan")
    expect(glm.getByText("Provider says no")).toBeInTheDocument()
    expect(glm.getByText(/only be used within/)).toBeInTheDocument()
    await user.click(glm.getByRole("button", { name: "Connect" }))
    await user.type(glm.getByLabelText("GLM Coding Plan key"), "secret-WXYZ")
    expect(glm.getByRole("button", { name: "Save key" })).toBeDisabled()
    await user.click(glm.getByRole("switch", { name: /Use it anyway/ }))
    await user.click(glm.getByRole("button", { name: "Save key" }))
    expect(await glm.findByText("Key ending in WXYZ")).toBeInTheDocument()

    await user.click(glm.getByRole("button", { name: "Use this plan" }))
    await user.type(glm.getByLabelText("Model"), "glm-5.4")
    await user.click(glm.getByRole("switch", { name: /read pictures/ }))
    const buttons = glm.getAllByRole("button", { name: "Use this plan" })
    await user.click(buttons[buttons.length - 1])
    await waitFor(() =>
      expect(sent).toEqual([
        { api_key: "secret-WXYZ", accept_risk: true },
        choice,
      ])
    )
    expect(
      await screen.findByRole("button", { name: "Use the Claude API" })
    ).toBeInTheDocument()
    expect(screen.queryByDisplayValue("secret-WXYZ")).not.toBeInTheDocument()
  })

  it("signs in to ChatGPT, with the pasted address where the browser can't return", async () => {
    let now: AiPlans = aiPlans
    let address: unknown
    server.use(
      http.get(api("/ai/plans"), () => HttpResponse.json(now)),
      http.post(api("/ai/plans/chatgpt/sign-in"), () => {
        now = { ...aiPlans, sign_in_waiting: true }
        return HttpResponse.json({
          url: "https://auth.openai.com/authorize?x=1",
          returns_here: false,
        })
      }),
      http.post(api("/ai/plans/chatgpt/finish"), async ({ request }) => {
        address = await request.json()
        now = withPlan("chatgpt", {
          connected: true,
          account: "op@example.org",
        })
        return HttpResponse.json(now)
      })
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    const chatgpt = await row("ChatGPT")
    await user.click(chatgpt.getByRole("button", { name: "Connect" }))
    await user.click(
      chatgpt.getByRole("button", { name: "Continue with ChatGPT" })
    )
    expect(
      await chatgpt.findByRole("link", { name: "Open the ChatGPT sign-in" })
    ).toHaveAttribute("href", "https://auth.openai.com/authorize?x=1")
    const back = "http://127.0.0.1:8080/api/ai/plans/chatgpt/callback?code=c"
    await user.type(chatgpt.getByLabelText("Address after signing in"), back)
    await user.click(chatgpt.getByRole("button", { name: "Finish sign-in" }))
    expect(
      await chatgpt.findByText("Signed in as op@example.org")
    ).toBeInTheDocument()
    expect(address).toEqual({ address: back })
  })

  it("says that runs are stopped when the chosen plan is gone, and goes back to Claude", async () => {
    server.use(
      http.get(api("/ai/plans"), () =>
        HttpResponse.json({
          ...aiPlans,
          choice: { plan: "chatgpt", model: "gpt-6.2-sol", vision: true },
        })
      ),
      http.delete(api("/ai/plan-choice"), () => HttpResponse.json(aiPlans))
    )
    await renderApp("/settings")
    expect(await screen.findByText(/AI runs are stopped/)).toBeInTheDocument()
    await userEvent.click(
      screen.getByRole("button", { name: "Use the Claude API" })
    )
    expect(await screen.findByText("Using the Claude API.")).toBeInTheDocument()
  })
})
