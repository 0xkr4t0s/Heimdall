import { createHash } from "node:crypto"
import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// M0 exit criteria (docs/09-roadmap.md): log in, create a case, upload a file and see its
// SHA-256, and watch the demo_echo job stream progress to the UI.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

test("M0 smoke: login, case, upload, live job", async ({ page }) => {
  await signIn(page)

  await page.getByRole("button", { name: "New case" }).first().click()
  const caseDialog = page.getByRole("dialog")
  await caseDialog.getByLabel("Title").fill("E2E harbour fire")
  await caseDialog.getByRole("button", { name: "Create case" }).click()
  await expect(page).toHaveURL(/\/cases\/[0-9A-Z]{26}$/)
  await expect(
    page.getByRole("heading", { name: "E2E harbour fire" })
  ).toBeVisible()

  const bytes = Buffer.from(`heimdall e2e ${Date.now()}\n`)
  const sha256 = createHash("sha256").update(bytes).digest("hex")
  await page
    .getByRole("navigation", { name: "Case sections" })
    .getByRole("link", { name: "Evidence" })
    .click()
  await page
    .getByLabel("Upload files")
    .setInputFiles({ name: "note.txt", mimeType: "text/plain", buffer: bytes })
  const detail = page.getByRole("complementary", { name: "Selected evidence" })
  await expect(detail.getByText(sha256)).toBeVisible()

  await page.getByRole("button", { name: "New job" }).click()
  const jobDialog = page.getByRole("dialog")
  await jobDialog.getByLabel("Tool").selectOption({ label: "Demo echo" })
  await jobDialog.getByLabel("Message").fill("e2e")
  await jobDialog.getByRole("button", { name: "Start job" }).click()
  await expect(page).toHaveURL(/\/jobs$/)
  await expect(page.getByText("Succeeded").first()).toBeVisible({
    timeout: 30_000,
  })
  await expect(page.getByText(/\d+ results, 1 evidence/)).toBeVisible()
})
