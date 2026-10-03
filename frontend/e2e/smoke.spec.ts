import { createHash } from "node:crypto"
import { expect, test } from "@playwright/test"

import { totp } from "./totp.ts"

// M0 exit criteria (docs/09-roadmap.md): log in, create a case, upload a file and see its
// SHA-256, and watch the demo_echo job stream progress to the UI.
const user = process.env.HEIMDALL_E2E_USER
const password = process.env.HEIMDALL_E2E_PASSWORD
const secret = process.env.HEIMDALL_E2E_TOTP_SECRET

test.skip(
  !user || !password || !secret,
  "run through scripts/e2e-smoke.sh, which seeds the operator"
)

test("M0 smoke: login, case, upload, live job", async ({ page }) => {
  await page.goto("/cases")
  await expect(page).toHaveURL(/\/login/)
  await page.getByLabel("Username").fill(user!)
  await page.getByLabel("Password").fill(password!)
  await page.getByLabel("Authenticator code").pressSequentially(totp(secret!))
  await page.getByRole("button", { name: "Sign in" }).click()
  await expect(page).toHaveURL(/\/cases$/)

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
  await jobDialog.getByLabel("Message").fill("e2e")
  await jobDialog.getByRole("button", { name: "Start job" }).click()
  await expect(page).toHaveURL(/\/jobs$/)
  await expect(page.getByText("Succeeded").first()).toBeVisible({
    timeout: 30_000,
  })
  await expect(page.getByText(/\d+ results, 1 evidence/)).toBeVisible()
})
