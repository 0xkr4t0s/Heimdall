import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import {
  RouterProvider,
  createMemoryHistory,
  createRootRoute,
  createRouter,
} from "@tanstack/react-router"
import { render, screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { HttpResponse, http } from "msw"
import { describe, expect, it } from "vitest"

import { api, server } from "@/test/msw"
import { ResultList } from "../result-view"
import { BENGALI, result, sha, transcript } from "./samples"

const CASE = "01K6CASE0000000000000000001"

async function show(payload: object) {
  const router = createRouter({
    routeTree: createRootRoute({
      component: () => (
        <ResultList results={[result("Transcript", payload)]} caseId={CASE} />
      ),
    }),
    history: createMemoryHistory(),
  })
  await router.load()
  render(
    <QueryClientProvider client={new QueryClient()}>
      <RouterProvider router={router as never} />
    </QueryClientProvider>
  )
}

function jobs() {
  const sent: unknown[] = []
  server.use(
    http.post(api(`/cases/${CASE}/jobs`), async ({ request }) => {
      sent.push(await request.json())
      return HttpResponse.json({ job_id: "J1", run_id: "R1" }, { status: 202 })
    })
  )
  return sent
}

describe("a transcript's question about its language (AI-019)", () => {
  it("offers the language's own model, and downloads only on a click", async () => {
    const sent = jobs()
    await show(transcript({ own_model: "missing", language_models: [BENGALI] }))
    screen.getByRole("heading", { name: "This sounds like Bengali" })
    expect(screen.getByText(/after a download of 1\.5 GB/)).toBeVisible()
    expect(screen.queryByText("No speech found.")).toBeNull()
    expect(sent).toEqual([])
    await userEvent.click(
      screen.getByRole("button", { name: "Download and transcribe" })
    )
    expect(
      await screen.findByRole("link", { name: "Open the new transcript's job" })
    ).toHaveAttribute("href", `/cases/${CASE}/jobs/J1`)
    expect(sent).toEqual([
      {
        adapters: ["media_transcribe_language"],
        input: { media_sha256: sha(27), language: "bn" },
      },
    ])
  })

  it("asks which language it is when the detection was unsure", async () => {
    const sent = jobs()
    await show(
      transcript({
        language: "mr",
        language_probability: 0.22,
        likely_languages: [
          { language: "mr", probability: 0.22 },
          { language: "ne", probability: 0.2 },
        ],
        language_models: [BENGALI],
      })
    )
    screen.getByRole("heading", { name: "Which language is this?" })
    const names = screen
      .getAllByRole("button")
      .map((b) => b.textContent)
      .filter((name) => name !== "Show JSON")
    // Bengali is a choice even where the detection didn't think of it.
    expect(names).toEqual([
      "Marathi22%",
      "Nepali20%",
      "Bengalidownloads 1.5 GB",
    ])
    await userEvent.click(screen.getByRole("button", { name: /Marathi/ }))
    await screen.findByRole("link", { name: "Open the new transcript's job" })
    expect(sent).toEqual([
      {
        adapters: ["media_transcribe"],
        input: { media_sha256: sha(27), language: "mr" },
      },
    ])
  })

  it("asks nothing where there is no choice", async () => {
    await show(transcript())
    expect(screen.getByText("No speech found.")).toBeVisible()
    expect(
      screen.queryByRole("heading", { name: /language|sounds/ })
    ).toBeNull()
  })

  it("says why a job couldn't start", async () => {
    server.use(
      http.post(api(`/cases/${CASE}/jobs`), () =>
        HttpResponse.json({ detail: "this case is closed" }, { status: 409 })
      )
    )
    await show(
      transcript({
        own_model: "missing",
        language_probability: null,
        language_models: [{ ...BENGALI, installed: true }],
      })
    )
    screen.getByRole("heading", { name: "Bengali needs its own speech model" })
    await userEvent.click(
      screen.getByRole("button", { name: "Transcribe again" })
    )
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "this case is closed"
    )
  })
})
