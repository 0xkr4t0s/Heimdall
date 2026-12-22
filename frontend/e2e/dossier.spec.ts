import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// CORE-017 (Q9b): a dossier written, given live blocks from the editor and from another screen, and
// exported, against the real API and worker.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

test("CORE-017: write a dossier with live blocks and export it", async ({
  page,
}) => {
  await signIn(page)
  await page.getByRole("button", { name: "New case" }).first().click()
  await page.getByRole("dialog").getByLabel("Title").fill("E2E dossier")
  await page.getByRole("button", { name: "Create case" }).click()
  await expect(page).toHaveURL(/\/cases\/[0-9A-Z]{26}$/)
  const sections = page.getByRole("navigation", { name: "Case sections" })
  const saved = page.getByRole("status").getByText("Saved", { exact: true })

  await sections.getByRole("link", { name: "Dossiers" }).click()
  await page.getByRole("button", { name: "New dossier" }).click()
  await page.getByRole("dialog").getByLabel("Title").fill("What we know")
  await page.getByRole("button", { name: "Create", exact: true }).click()
  await page.getByRole("button", { name: "Write", exact: true }).click()
  await page
    .getByRole("combobox", { name: "Text" })
    .pressSequentially("# Summary\nNothing yet.\n/table")
  await page.keyboard.press("Enter")
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Add", exact: true })
    .click()
  const blocks = page.getByRole("list", { name: "Blocks" })
  await expect(blocks.getByText("Nothing in the case fits.")).toBeVisible()
  await expect(saved).toBeVisible()

  await sections.getByRole("link", { name: "Evidence" }).click()
  await page.getByLabel("Upload files").setInputFiles({
    name: "note.txt",
    mimeType: "text/plain",
    buffer: Buffer.from("heimdall e2e dossier\n"),
  })
  await page.getByRole("button", { name: "Add to dossier" }).click()
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Add", exact: true })
    .click()
  await page.getByRole("button", { name: "Open", exact: true }).click()
  await expect(blocks.getByRole("link", { name: "note.txt" })).toBeVisible()

  // Dragged above the table by its handle.
  const evidence = blocks.getByRole("listitem", { name: "Evidence" })
  await evidence.hover()
  await evidence
    .getByTitle("Drag to move")
    .dragTo(blocks.getByRole("listitem", { name: "Table" }), {
      targetPosition: { x: 40, y: 4 },
    })
  await expect(blocks.locator("li[data-at='1']")).toHaveAccessibleName(
    "Evidence"
  )
  await expect(saved).toBeVisible()

  await page.getByRole("button", { name: "Export" }).click()
  await page.getByRole("dialog").getByRole("button", { name: "Export" }).click()
  await expect(
    page.getByRole("link", { name: /^Download report/ })
  ).toBeVisible({ timeout: 30_000 })
})
