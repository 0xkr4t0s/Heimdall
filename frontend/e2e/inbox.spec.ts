import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// UI-007: a run that needs a person shows on the first screen and in the page's title, and is
// answered from there by keyboard.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

test("waiting for you: a run is answered from the list", async ({ page }) => {
  test.setTimeout(120_000) // signing in can wait 30 s for a fresh code, and two waits follow
  await signIn(page)
  const me = await (await page.request.get("/api/auth/me")).json()
  const headers = { "X-CSRF-Token": me.csrf_token as string }
  const title = `Waiting ${Date.now()}`
  const created = await page.request.post("/api/cases", {
    headers,
    data: { title },
  })
  const caseId = (await created.json()).id as string
  const started = await page.request.post(`/api/cases/${caseId}/jobs`, {
    headers,
    data: {
      adapters: ["demo_echo"],
      input: { message: "e2e inbox", ask_human: true },
    },
  })
  expect(started.status()).toBe(202)

  await page.goto("/")
  const item = page.getByRole("option", { name: new RegExp(title) })
  await expect(item).toBeVisible({ timeout: 45_000 })
  await expect(page).toHaveTitle(/^\(\d+\) Waiting for you · Heimdall$/)
  await item.click()
  await expect(page.getByRole("button", { name: /^Resume/ })).toBeEnabled()
  await page.keyboard.press("Enter")
  await expect(item).toBeHidden()

  await page
    .getByRole("region", { name: /^Finished/ })
    .getByRole("link", { name: new RegExp(title) })
    .click({ timeout: 45_000 })
  await expect(page).toHaveURL(new RegExp(`/cases/${caseId}/jobs/`))
  await expect(page.getByText("Succeeded").first()).toBeVisible()
})
