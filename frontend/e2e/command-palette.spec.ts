import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// UI-004 with the keyboard alone: jump to a case, find an entity, run a tool on it, start a job.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

// 1×1 PNG
const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64"
)

test("command palette by keyboard", async ({ page }) => {
  await signIn(page)
  const me = await (await page.request.get("/api/auth/me")).json()
  const headers = { "X-CSRF-Token": me.csrf_token as string }
  const word = `quay${Date.now()}`
  const created = await page.request.post("/api/cases", {
    headers,
    data: { title: `Palette ${word}` },
  })
  expect(created.ok()).toBeTruthy()
  const caseId = (await created.json()).id as string
  const uploaded = await page.request.post(`/api/cases/${caseId}/evidence`, {
    headers,
    multipart: {
      file: { name: "dot.png", mimeType: "image/png", buffer: PNG },
    },
  })
  expect(uploaded.ok()).toBeTruthy()
  const sha256 = (await uploaded.json()).sha256 as string
  const entity = await page.request.post(`/api/cases/${caseId}/entities`, {
    headers,
    data: {
      schema: "Image",
      properties: { fileName: [`${word} crane`], contentHash: [sha256] },
    },
  })
  expect(entity.ok(), await entity.text()).toBeTruthy()
  const entityId = (await entity.json()).id as string

  await page.reload()
  const palette = page.getByRole("dialog", { name: "Command palette" })
  const type = async (text: string) => {
    await page.keyboard.press("Control+k")
    await expect(palette.getByRole("combobox")).toBeFocused()
    await page.keyboard.type(text)
  }

  await expect(page.getByRole("heading", { name: "Cases" })).toBeVisible()
  await type(word)
  await expect(
    palette.getByRole("group", { name: "Cases" }).getByRole("option")
  ).toHaveAttribute("aria-selected", "true")
  await page.keyboard.press("Enter")
  await expect(page).toHaveURL(new RegExp(`/cases/${caseId}$`))
  await expect(palette).toBeHidden()

  // Part of a word is enough inside the case.
  await type(word.slice(2))
  const hit = palette
    .getByRole("group", { name: "Entities in this case" })
    .getByRole("option")
  await expect(hit).toHaveAttribute("aria-selected", "true")
  await page.keyboard.press("Enter")
  await expect(page).toHaveURL(new RegExp(`/graph\\?root=${entityId}$`))
  await expect(
    page.getByRole("complementary", { name: "Selected entity" })
  ).toContainText(`${word} crane`)

  await type("metadata")
  await expect(
    palette.getByRole("group", { name: `Run on ${word} crane` })
  ).toBeVisible()
  await page.keyboard.press("Enter")
  await expect(page.getByText(/^Started /)).toBeVisible()

  await type("demo echo")
  await page.keyboard.press("Enter")
  const form = page.getByRole("dialog", { name: "New job" })
  await expect(form.getByLabel("Tool")).toHaveValue("demo_echo")
  await form.getByLabel("Message").fill("palette")
  await form.getByRole("button", { name: "Start job" }).press("Enter")
  await expect(page).toHaveURL(/\/jobs$/)
  await expect(page.getByText("Succeeded").first()).toBeVisible({
    timeout: 30_000,
  })
})
