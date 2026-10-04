import { expect, type Page } from "@playwright/test"

import { totp } from "./totp.ts"

export const user = process.env.HEIMDALL_E2E_USER
export const password = process.env.HEIMDALL_E2E_PASSWORD
export const secret = process.env.HEIMDALL_E2E_TOTP_SECRET
export const seeded = Boolean(user && password && secret)

// The backend refuses a TOTP code that was already used (replay protection), so a second sign-in
// in the same 30 s window waits for the next code. Tests run serially (playwright.config.ts).
let lastCode = ""

async function freshCode(): Promise<string> {
  let code = totp(secret!)
  while (code === lastCode) {
    await new Promise((resolve) => setTimeout(resolve, 1_000))
    code = totp(secret!)
  }
  lastCode = code
  return code
}

export async function signIn(page: Page, path = "/cases") {
  await page.goto(path)
  await expect(page).toHaveURL(/\/login/)
  await page.getByLabel("Username").fill(user!)
  await page.getByLabel("Password").fill(password!)
  await page
    .getByLabel("Authenticator code")
    .pressSequentially(await freshCode())
  await page.getByRole("button", { name: "Sign in" }).click()
  await expect(page).toHaveURL(new RegExp(`${path}$`))
}
