import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// GRAPH-013 against the real API: one person in two cases, found by search, said to be the same,
// noted on, looked back to, and taken apart again.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

test("one person across cases", async ({ page }) => {
  await signIn(page)
  const me = await (await page.request.get("/api/auth/me")).json()
  const headers = { "X-CSRF-Token": me.csrf_token as string }
  const post = async (path: string, data: object) => {
    const answer = await page.request.post(`/api${path}`, { headers, data })
    expect(answer.ok(), await answer.text()).toBeTruthy()
    return (await answer.json()).id as string
  }
  const word = `visser${Date.now()}`
  const [fire, crane] = [
    await post("/cases", { title: `Fire ${word}` }),
    await post("/cases", { title: `Crane ${word}` }),
  ]
  const marta = await post(`/cases/${fire}/entities`, {
    schema: "Person",
    properties: { name: [`Marta ${word}`], birthDate: ["1984-03-11"] },
  })
  await post(`/cases/${crane}/entities`, {
    schema: "Person",
    properties: { name: [`Greta ${word}`], birthDate: ["1985"] },
  })

  await page.goto(`/search?q=${word}&kind=entity`)
  await page.getByRole("link", { name: `Marta ${word}` }).click()
  await expect(page).toHaveURL(new RegExp(`/entities/${marta}$`))
  await expect(page.getByText("Person in one case")).toBeVisible()

  await page.getByRole("button", { name: "Same as…" }).click()
  const dialog = page.getByRole("dialog")
  await dialog.getByLabel("Find it by name").fill(word)
  await page.keyboard.press("Enter")
  await dialog.getByRole("button", { name: `Greta ${word}` }).click()
  await dialog.getByLabel("Why (optional)").fill("Same signature")
  await dialog.getByRole("button", { name: "They are the same" }).click()
  await expect(page.getByText("Person in 2 cases")).toBeVisible()
  const known = page.getByRole("region", { name: "What is known" })
  await expect(known).toContainText("The cases or sources disagree")
  await expect(known).toContainText("1985")

  const notes = page.getByRole("region", { name: "Notes" })
  await notes.getByLabel("New note").fill("Seen on the quay")
  await notes.getByLabel("Keep it in").selectOption({ label: `Crane ${word}` })
  await notes.getByRole("button", { name: "Add note" }).click()
  await expect(
    notes.getByRole("listitem").filter({ hasText: "Seen on the quay" })
  ).toContainText(`Crane ${word}`)

  // Made today, so nothing was known on an earlier day.
  await page.getByLabel("Look back to").fill("2020-01-01")
  await page.getByRole("button", { name: "Show" }).click()
  await expect(
    page.getByText("Nothing was known about it by then.")
  ).toBeVisible()
  await expect(
    page.getByRole("region", { name: "What changed since 1 Jan 2020" })
  ).toContainText(`Greta ${word}`)
  await page.getByRole("button", { name: "Back to now" }).click()

  await page.getByRole("button", { name: /^Take back/ }).click()
  await expect(page.getByText("Person in one case")).toBeVisible()
  await expect(known).not.toContainText("1985")

  await page.getByRole("link", { name: "Links in the Explorer" }).click()
  await expect(page.getByRole("heading", { name: "Explorer" })).toBeVisible()
  await expect(page.getByText(/^Linked to Marta/)).toBeVisible()
})
