import { createHash } from "node:crypto"
import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// UI-010 against the real API: a file found by the search across cases opens over the results,
// Back and Esc return to them, and a file deleted there is gone from them.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

test("evidence opens over the screen it is linked from", async ({ page }) => {
  await signIn(page)
  const me = await (await page.request.get("/api/auth/me")).json()
  const headers = { "X-CSRF-Token": me.csrf_token as string }
  const word = `kestrel${Date.now()}`
  const made = await page.request.post("/api/cases", {
    headers,
    data: { title: `Quay ${word}` },
  })
  expect(made.ok(), await made.text()).toBeTruthy()
  const caseId = (await made.json()).id as string
  const bytes = Buffer.from(`Seen at the south quay: ${word}\n`)
  const sha256 = createHash("sha256").update(bytes).digest("hex")
  const uploaded = await page.request.post(`/api/cases/${caseId}/evidence`, {
    headers,
    multipart: {
      file: { name: "quay.txt", mimeType: "text/plain", buffer: bytes },
    },
  })
  expect(uploaded.ok(), await uploaded.text()).toBeTruthy()

  const results = `/search?q=${word}&kind=evidence`
  await page.goto(results)
  const link = page.getByRole("link", { name: "quay.txt" })
  const panel = page.getByRole("dialog", { name: "Evidence" })
  await link.click()
  await expect(panel.getByText(sha256)).toBeVisible()
  await expect(panel.getByRole("link", { name: `Quay ${word}` })).toBeVisible()
  // UI-011: what can be run on the file, from the server's list of tools.
  await expect(
    panel.getByRole("region", { name: "Read it" }).getByText(/extraction/i)
  ).toBeVisible()
  await expect(page).toHaveURL(results)
  await page.goBack()
  await expect(panel).toBeHidden()
  await expect(page).toHaveURL(results)

  await link.click()
  await panel.getByRole("button", { name: "Check hash now" }).click()
  await expect(page.getByText("Hash matches the stored file")).toBeVisible()
  await page.keyboard.press("Escape")
  await expect(panel).toBeHidden()
  await expect(link).toBeFocused()

  await link.click()
  await panel.getByRole("button", { name: "Delete file" }).click()
  const question = page.getByRole("alertdialog")
  await question.getByLabel("Reason").fill("Not needed")
  await question.getByRole("button", { name: "Delete file" }).click()
  await expect(panel).toBeHidden()
  await expect(link).toBeHidden()
  await expect(page).toHaveURL(results)
})
