import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// UI-003 (M1.4b): a browser run waiting for the operator shows its real browser in the live view
// (API WebSocket relay → x11vnc on the browser worker's Xvfb), and resuming finishes the job.
// The warm-up adapter provides the waiting browser run: no search engine adapters exist yet.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

test("UI-003 hand-off: live browser, then resume", async ({ page }) => {
  await signIn(page)
  const me = await (await page.request.get("/api/auth/me")).json()
  const headers = { "X-CSRF-Token": me.csrf_token as string }
  const created = await page.request.post("/api/cases", {
    headers,
    data: { title: "E2E hand-off" },
  })
  const caseId = (await created.json()).id as string
  // The e2e stack has no VPN route; warm up over the direct route.
  const patched = await page.request.patch("/api/adapters/browser_warmup", {
    headers,
    data: { egress_route: "direct" },
  })
  expect(patched.ok()).toBe(true)
  const started = await page.request.post(`/api/cases/${caseId}/jobs`, {
    headers,
    data: {
      adapters: ["browser_warmup"],
      input: { adapter: "browser_warmup" },
    },
  })
  expect(started.status()).toBe(202)

  await page.goto(`/cases/${caseId}/jobs`)
  await page
    .getByRole("link", { name: "Open live browser" })
    .click({ timeout: 45_000 })
  await expect(page.getByRole("status")).toContainText("Connected", {
    timeout: 20_000,
  })
  const screen = page.getByTestId("live-browser").locator("canvas")
  await expect(screen).toBeVisible()
  // noVNC sizes its canvas to the remote display (Xvfb 1920x1080) once the first frame arrives.
  await expect
    .poll(() =>
      screen.evaluate((c) => (c as unknown as { width: number }).width)
    )
    .toBe(1920)

  await page.getByRole("button", { name: "Resume job" }).click()
  await expect(page).toHaveURL(new RegExp(`/cases/${caseId}/jobs$`))
  await expect(page.getByText("Succeeded").first()).toBeVisible({
    timeout: 30_000,
  })
})
