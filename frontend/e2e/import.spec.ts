import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// GRAPH-009, GRAPH-008 and GRAPH-010 against the real API: a spreadsheet uploaded, its columns said,
// previewed, loaded and taken back; then an entity stream.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

const CALLS = [
  "Caller,Called,Owner,Date",
  "+442079460011,+442079460022,Marta Visser,03/04/2024",
  "+442079460011,+442079460022,Marta Visser,05/04/2024",
  "+442079460033,+442079460011,Tomas Okafor,06/04/2024",
].join("\n")

test("a spreadsheet and an entity stream into a case and out again", async ({
  page,
}) => {
  await signIn(page)
  const me = await (await page.request.get("/api/auth/me")).json()
  const made = await page.request.post("/api/cases", {
    headers: { "X-CSRF-Token": me.csrf_token as string },
    data: { title: `Import ${Date.now()}` },
  })
  const caseId = (await made.json()).id as string

  await page.goto(`/cases/${caseId}/graph`)
  await page.getByRole("link", { name: "Import a spreadsheet" }).click()
  await page.getByLabel("Upload a file to import").setInputFiles({
    name: "calls.csv",
    mimeType: "text/csv",
    buffer: Buffer.from(CALLS),
  })
  await expect(page.getByRole("heading", { name: "calls.csv" })).toBeVisible()

  // The names say who called whom; the owner's column is ours to place.
  const sheet = page.getByRole("region", { name: "The sheet" })
  await expect(sheet.getByRole("button", { name: /^Caller/ })).toContainText(
    "phone"
  )
  await sheet.getByRole("button", { name: /^Owner/ }).click()
  await page
    .getByRole("group", { name: "Column Owner" })
    .getByLabel("Use it for")
    .selectOption({ label: "Name" })

  // 03/04 can be two days, so it asks.
  const asks = page.getByRole("region", { name: "Questions about the file" })
  await asks.getByRole("button", { name: "Day first" }).click()
  await expect(asks).toBeHidden()

  const load = page.getByRole("button", { name: "Import", exact: true })
  await expect(load).toBeDisabled()
  await page.getByRole("button", { name: "Preview", exact: true }).click()
  const preview = page.getByRole("region", { name: "Preview" })
  await expect(preview).toContainText("3 rows would add 5 entities")
  await expect(preview).toContainText("2024-04-03")
  await load.click()
  const done = page.getByRole("region", { name: "Imported" })
  await expect(done).toContainText("5 new entities")

  await page.goto(`/cases/${caseId}/evidence/import`)
  const past = page.getByRole("region", { name: "Imported so far" })
  await expect(past).toContainText("calls.csv")
  await past.getByRole("button", { name: "Undo" }).click()
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Undo import" })
    .click()
  await expect(past).toContainText("5 entities and")

  await page.getByLabel("Upload a file to import").setInputFiles({
    name: "people.ftm.json",
    mimeType: "application/json",
    buffer: Buffer.from(
      '{"id":"a","schema":"Person","properties":{"name":["Greta Lindqvist"]}}\n'
    ),
  })
  await page.getByRole("button", { name: "Import", exact: true }).click()
  await expect(done).toContainText("1 new entity")
  await done.getByRole("link", { name: "Open the graph" }).click()
  await expect(page).toHaveURL(/\/graph$/)
})
