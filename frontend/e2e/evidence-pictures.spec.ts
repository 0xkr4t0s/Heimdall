import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"
import { png } from "./png.ts"
import { openSection } from "./sections.ts"

// UI-010 against the real API: uploads show as small pictures or the start of their text, the
// search finds a word inside a file, and the filters stand in the address.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

test("evidence is browsed as pictures", async ({ page }) => {
  await signIn(page)
  const me = await (await page.request.get("/api/auth/me")).json()
  const headers = { "X-CSRF-Token": me.csrf_token as string }
  const made = await page.request.post("/api/cases", {
    headers,
    data: { title: "E2E pictures" },
  })
  expect(made.ok(), await made.text()).toBeTruthy()
  await page.goto(`/cases/${(await made.json()).id as string}`)
  await openSection(page, "Evidence")
  await expect(page.getByText("No evidence yet")).toBeVisible()

  const upload = page.getByLabel("Upload files")
  const detail = page.getByRole("complementary", { name: "Selected evidence" })
  await upload.setInputFiles({
    name: "harbor.png",
    mimeType: "image/png",
    buffer: png(640, 360),
  })
  await expect(detail.getByRole("heading", { level: 2 })).toHaveText(
    "harbor.png"
  )
  await upload.setInputFiles({
    name: "call.txt",
    mimeType: "text/plain",
    buffer: Buffer.from("The kestrel was moored at the south quay.\n"),
  })
  await expect(detail.getByRole("heading", { level: 2 })).toHaveText("call.txt")

  // Two files uploaded one after the other share a heading.
  const uploads = page.getByRole("region", { name: "Uploaded by you" })
  const photo = uploads.getByRole("button", { name: /^harbor\.png/ })
  const text = uploads.getByRole("button", { name: /call\.txt/ })
  await expect(text).toContainText("The kestrel was moored")
  // The API made the picture, and the browser could show it.
  await expect(photo.locator("img")).toHaveJSProperty("complete", true)
  await expect(photo.locator("img")).not.toHaveJSProperty("naturalWidth", 0)

  await photo.click()
  await expect(detail.getByRole("heading", { level: 2 })).toHaveText(
    "harbor.png"
  )
  await expect(page).toHaveURL(/\?sha=[0-9a-f]{64}$/)

  await page.getByRole("searchbox", { name: "Search evidence" }).fill("kestrel")
  await expect(page).toHaveURL(/[?&]q=kestrel/)
  const found = page.getByRole("region", { name: "call.txt" })
  await expect(found).toBeVisible()
  await expect(photo).toBeHidden()
  await page.getByRole("button", { name: "Pictures", exact: true }).click()
  await expect(page.getByText("Nothing matches")).toBeVisible()
  await page.reload()
  await expect(page.getByText("Nothing matches")).toBeVisible()
  await page.getByRole("button", { name: "Show everything" }).first().click()
  await expect(photo).toBeVisible()

  await page.getByRole("button", { name: "Show as a list" }).click()
  await expect(page.getByRole("row", { name: /harbor\.png/ })).toBeVisible()
  await expect(page).toHaveURL(/[?&]view=list/)
})
