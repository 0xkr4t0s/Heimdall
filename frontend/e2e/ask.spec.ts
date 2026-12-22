import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// AI-015 against the real API, which has no model here: a question asked with the palette ends
// saying why it has no answer, is listed in its case, and can be deleted.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

test("a question that no model can answer says so", async ({ page }) => {
  await signIn(page)
  const me = await (await page.request.get("/api/auth/me")).json()
  const title = `Quay ${Date.now()}`
  const made = await page.request.post("/api/cases", {
    headers: { "X-CSRF-Token": me.csrf_token as string },
    data: { title, llm_policy: "hosted" },
  })
  expect(made.ok(), await made.text()).toBeTruthy()
  const { id } = await made.json()

  await page.goto(`/cases/${id}/ask`)
  await expect(page.getByText("No questions yet")).toBeVisible()
  await page.keyboard.press("Control+k")
  await page.keyboard.type("Who owns the boat?")
  const ask = page.getByRole("option", { name: /^Ask this case/ })
  await expect(ask).toHaveAttribute("aria-selected", "true")
  await page.keyboard.press("Enter")
  await expect(page).toHaveURL(new RegExp(`/cases/${id}/ask/\\w+$`))
  await expect(
    page.getByRole("heading", { name: "Who owns the boat?" })
  ).toBeVisible()
  await expect(page.getByText(/^There is no answer:/)).toBeVisible({
    timeout: 30_000,
  })
  await expect(page.getByRole("link", { name: "Open Settings" })).toBeVisible()

  await page.getByRole("link", { name: "All questions" }).click()
  await page.getByRole("link", { name: /Who owns the boat\?/ }).click()
  await page.getByRole("button", { name: "Delete" }).click()
  await page.getByRole("button", { name: "Delete question" }).click()
  await expect(page.getByText("No questions yet")).toBeVisible()
})
