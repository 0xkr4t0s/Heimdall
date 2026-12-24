import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { AiPlans, PlanSignInOut } from "@/api/gen/types.gen"
import { aiPlans, aiUsage, api, noPlanSignIn, server } from "@/test/msw"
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
    expect(glm.queryByRole("switch", { name: /listen to sound/ })).toBeNull()
    expect(glm.getByText(/takes no sound/)).toBeInTheDocument()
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

  it("signs in to a plan on the local helper, with the code from the page", async () => {
    let plans: AiPlans = { ...aiPlans, key_storage_ready: false }
    let signIn: PlanSignInOut = { ...noPlanSignIn, helper: "ready" }
    const sent: unknown[] = []
    server.use(
      http.get(api("/ai/plans"), () => HttpResponse.json(plans)),
      http.get(api("/helper/sign-in"), () => HttpResponse.json(signIn)),
      http.post(
        api("/helper/plans/claudecode/sign-in"),
        async ({ request }) => {
          sent.push(await request.json())
          signIn = {
            ...signIn,
            running: {
              plan: "claudecode",
              progress: null,
              open: {
                url: "https://claude.ai/oauth/authorize?x=1",
                code: null,
                wants_code: true,
              },
            },
          }
          return HttpResponse.json(signIn)
        }
      ),
      http.post(api("/helper/sign-in/code"), async ({ request }) => {
        sent.push(await request.json())
        plans = {
          ...withPlan("claudecode", { connected: true }),
          key_storage_ready: false,
        }
        signIn = {
          helper: "ready",
          running: null,
          last_end: { plan: "claudecode", signed_in: true, message: null },
        }
        return new HttpResponse(null, { status: 204 })
      }),
      http.get(api("/ai/plans/claudecode/models"), () =>
        HttpResponse.json({
          models: [{ id: "opus", name: "Opus", vision: true }],
        })
      )
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    const claude = await row("Claude Code")
    await user.click(claude.getByRole("button", { name: "Connect" }))
    const start = await claude.findByRole("button", {
      name: "Sign in to Claude Code",
    })
    expect(start).toBeDisabled()
    await user.click(
      claude.getByRole("switch", { name: /what Anthropic says/ })
    )
    await user.click(start)
    expect(
      await claude.findByRole("link", { name: "Open the Claude Code sign-in" })
    ).toHaveAttribute("href", "https://claude.ai/oauth/authorize?x=1")
    await user.type(claude.getByLabelText("Code from the page"), "abc#def")
    await user.click(claude.getByRole("button", { name: "Send code" }))
    expect(
      await claude.findByText("Signed in on your computer", undefined, {
        timeout: 5000,
      })
    ).toBeInTheDocument()
    expect(sent).toEqual([{ accept_risk: true }, { code: "abc#def" }])

    // The model's own answer about pictures sets the switch.
    await user.click(claude.getByRole("button", { name: "Use this plan" }))
    await claude.findByText("Pick one from the list or type its id.")
    await user.type(claude.getByLabelText("Model"), "opus")
    expect(claude.getByRole("switch", { name: /read pictures/ })).toBeChecked()
  }, 15_000)

  it("says what the local helper needs, and why a sign-in failed", async () => {
    let signIn: PlanSignInOut = noPlanSignIn
    server.use(
      http.get(api("/helper/sign-in"), () => HttpResponse.json(signIn))
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    const claude = await row("Claude Code")
    await user.click(claude.getByRole("button", { name: "Connect" }))
    expect(
      await claude.findByText(/Pair it under Local helper/)
    ).toBeInTheDocument()
    signIn = { ...noPlanSignIn, helper: "not_connected" }
    await user.click(claude.getByRole("button", { name: "Check again" }))
    expect(await claude.findByText(/heimdall-helper run/)).toBeInTheDocument()
    signIn = {
      helper: "ready",
      running: null,
      last_end: {
        plan: "claudecode",
        signed_in: false,
        message: "the code ran out",
      },
    }
    await user.click(claude.getByRole("button", { name: "Check again" }))
    expect(
      await claude.findByText("Couldn't sign in: the code ran out")
    ).toBeInTheDocument()
  })

  it("says when a sign-out left the sign-in on the computer, and deletes it later", async () => {
    let plans = withPlan("claudecode", { connected: true })
    let deleted = false
    server.use(
      http.get(api("/ai/plans"), () => HttpResponse.json(plans)),
      http.post(api("/helper/plans/claudecode/sign-out"), () => {
        plans = aiPlans
        const answer = HttpResponse.json({ deleted })
        deleted = true
        return answer
      })
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    const claude = await row("Claude Code")
    await user.click(claude.getByRole("button", { name: "Sign out" }))
    expect(
      await claude.findByText(/still on your computer/)
    ).toBeInTheDocument()
    await user.click(claude.getByRole("button", { name: "Delete sign-in" }))
    await waitFor(() =>
      expect(claude.queryByText(/still on your computer/)).toBeNull()
    )
  })
})

describe("APIs billed by use in Settings (AI-017)", () => {
  const connected = withPlan("openrouter", {
    takes_sound: true,
    connected: true,
    key_hint: "WXYZ",
  })

  it("takes a key without conditions, and a model with its listed price", async () => {
    const sent: unknown[] = []
    const choice = {
      plan: "openrouter",
      model: "a/sees",
      vision: true,
      hears: true,
    }
    server.use(
      http.put(api("/ai/plans/openrouter/key"), async ({ request }) => {
        sent.push(await request.json())
        return HttpResponse.json(connected)
      }),
      http.get(api("/ai/plans/openrouter/models"), () =>
        HttpResponse.json({
          models: [
            {
              id: "a/sees",
              name: "Sees",
              vision: true,
              hears: true,
              price: { input: 0.8, output: 4 },
            },
          ],
        })
      ),
      http.put(api("/ai/plan-choice"), async ({ request }) => {
        sent.push(await request.json())
        return HttpResponse.json({ ...connected, choice })
      })
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    const list = within(
      await screen.findByRole("list", { name: "APIs billed by use" })
    )
    expect(list.getAllByRole("listitem")).toHaveLength(1)
    const router = await row("OpenRouter")
    expect(router.queryByText("Allowed by provider")).toBeNull()
    await user.click(router.getByRole("button", { name: "Connect" }))
    await user.type(router.getByLabelText("OpenRouter key"), "sk-or-WXYZ")
    await user.click(router.getByRole("button", { name: "Save key" }))
    await user.click(
      await router.findByRole("button", { name: "Use this API" })
    )
    await router.findByText("Pick one from the list or type its id.")
    await user.type(router.getByLabelText("Model"), "a/sees")
    expect(router.getByRole("switch", { name: /read pictures/ })).toBeChecked()
    expect(
      router.getByRole("switch", { name: /listen to sound/ })
    ).toBeChecked()
    expect(router.getByLabelText(/^Input/)).toHaveValue("0.8")
    expect(router.getByLabelText(/^Output/)).toHaveValue("4")
    const buttons = router.getAllByRole("button", { name: "Use this API" })
    await user.click(buttons[buttons.length - 1])
    await waitFor(() =>
      expect(sent).toEqual([
        { api_key: "sk-or-WXYZ", accept_risk: false },
        { ...choice, price: { input: 0.8, output: 4 } },
      ])
    )
  })

  it("shows the price that was saved, and wants both or neither", async () => {
    const sent: unknown[] = []
    const now = {
      ...connected,
      choice: {
        plan: "openrouter",
        model: "b/new",
        vision: false,
        hears: false,
      },
    }
    server.use(
      http.get(api("/ai/plans"), () => HttpResponse.json(now)),
      http.get(api("/ai/usage"), () =>
        HttpResponse.json({
          ...aiUsage,
          hosted_model: "b/new",
          limits: {
            ...aiUsage.limits,
            prices: { "b/new": { input: 1, output: 2 } },
          },
        })
      ),
      http.get(api("/ai/plans/openrouter/models"), () =>
        HttpResponse.json({ detail: "it is down" }, { status: 502 })
      ),
      http.put(api("/ai/plan-choice"), async ({ request }) => {
        sent.push(await request.json())
        return HttpResponse.json(now)
      })
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    // The spend caps are about the chosen model.
    expect(
      await screen.findByLabelText("b/new input, $ per million tokens")
    ).toHaveValue("1")
    const router = await row("OpenRouter")
    await user.click(router.getByRole("button", { name: "Change model" }))
    const output = await router.findByLabelText(/^Output/)
    await waitFor(() => expect(output).toHaveValue("2"))
    await user.clear(output)
    await user.click(router.getByRole("button", { name: "Use this API" }))
    expect(
      await router.findByText("Give both prices as numbers, or neither.")
    ).toBeInTheDocument()
    expect(sent).toEqual([])
    await user.clear(router.getByLabelText(/^Input/))
    await user.click(router.getByRole("button", { name: "Use this API" }))
    await waitFor(() => expect(sent).toEqual([{ ...now.choice, price: null }]))
  })
})
