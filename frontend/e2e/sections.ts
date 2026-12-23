import { expect, type Page } from "@playwright/test"

/** Opens a tab of the case: on the line, or under More when it doesn't fit there. */
export async function openSection(page: Page, name: string) {
  const sections = page.getByRole("navigation", { name: "Case sections" })
  // The title's width decides how many tabs fit, so wait for this case's, not for the heading of
  // the screen before it.
  await expect(
    page
      .locator("header")
      .filter({ has: sections })
      .getByRole("heading", { level: 1 })
  ).toBeVisible()
  const tab = sections.getByRole("link", { name, exact: true })
  if (await tab.isVisible()) return tab.click()
  await sections.getByRole("button", { name: /^More/ }).click()
  await page.getByRole("menuitem", { name, exact: true }).click()
}
