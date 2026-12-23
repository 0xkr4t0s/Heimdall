import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// AI-009, UI-007 against the real API, which has no model here: an investigation opened from the
// question box says why it can't go on, waits in the inbox, takes a note and is closed.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")
test.use({ viewport: { width: 1280, height: 800 } })

test("an investigation that no model can run says so", async ({ page }) => {
  await signIn(page)
  const me = await (await page.request.get("/api/auth/me")).json()
  const made = await page.request.post("/api/cases", {
    headers: { "X-CSRF-Token": me.csrf_token as string },
    data: { title: `Quay ${Date.now()}`, llm_policy: "hosted" },
  })
  expect(made.ok(), await made.text()).toBeTruthy()
  const { id } = await made.json()
  const goal = `Who runs shop ${Date.now()}?`

  await page.goto(`/cases/${id}/ask`)
  await page.getByLabel("Ask this case").fill(goal)
  await page.getByRole("button", { name: "Investigate…" }).click()
  await expect(page.getByText("No investigations yet")).toBeVisible()
  await expect(page.getByLabel("What should it find out?")).toHaveValue(goal)
  await page.getByRole("button", { name: "Start", exact: true }).click()

  await expect(page).toHaveURL(new RegExp(`/cases/${id}/investigations/\\w+$`))
  await expect(page.getByRole("heading", { name: goal })).toBeVisible()
  await expect(page.getByText(/^It stopped: /)).toBeVisible({ timeout: 30_000 })
  await page
    .getByRole("textbox", { name: /^Tell it something/ })
    .fill("Read the post first.")
  await page.getByRole("button", { name: "Only send" }).click()
  await expect(page.getByText("You told it:")).toBeVisible()
  const overflow = await page.evaluate<number>(
    "document.documentElement.scrollWidth - window.innerWidth"
  )
  expect(overflow).toBeLessThanOrEqual(0)

  await page.goto("/")
  await page
    .getByRole("option", { name: new RegExp(goal.slice(0, -1)) })
    .click()
  await page
    .getByRole("complementary", { name: "Chosen item" })
    .getByRole("link", { name: /Open the investigation/ })
    .click()
  await page.getByRole("button", { name: "Close", exact: true }).click()
  await expect(page.getByRole("button", { name: "Reopen" })).toBeVisible()
})
