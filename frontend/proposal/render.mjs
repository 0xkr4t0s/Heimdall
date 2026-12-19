// Run against the isolated Vite page. Pass --save to refresh the proposal plates.
import { chromium, expect } from "@playwright/test"
import { fileURLToPath } from "node:url"

const base = "http://localhost:5173"
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM })
try {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  const problems = []
  page.on("pageerror", (error) => problems.push(error.message))
  page.on("websocket", (socket) => {
    if (new URL(socket.url()).host !== new URL(base).host)
      problems.push(socket.url())
  })
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url())
    if (url.origin !== base || url.pathname.startsWith("/api/")) {
      problems.push(url.href)
      return route.abort()
    }
    return route.continue()
  })
  await page.goto(base + "/proposal/")
  const button = (name) => page.getByRole("button", { name, exact: true })
  const click = (name) => button(name).click({ timeout: 4000 })
  async function capture(name) {
    await page.mouse.move(1, 1)
    await page.evaluate(async () => {
      await document.fonts.ready
      await Promise.all(Array.from(document.images, (i) => i.decode()))
    })
    await expect(page.locator("main")).toBeInViewport()
    if (process.argv.includes("--save")) {
      const path = fileURLToPath(
        new URL("../../docs/design/" + name + ".jpg", import.meta.url)
      )
      await page.screenshot({ path, quality: 93 })
    }
    console.log(name)
  }
  await expect(button("Confirm location")).toBeVisible()
  await capture("locate")
  await click("Review")
  await capture("review")
  await click("Evidence")
  await capture("evidence")
  await click("Capture page")
  await click("Simulate capture")
  await click("Inspect saved text")
  await expect(page.locator("pre")).toContainText("@quaylog")
  await page
    .getByRole("button", { name: /harbor_04.webp/ })
    .first()
    .click()
  await click("Reverse search · Partial")
  await click("Simulate retry of failed run")
  await expect(page.getByText("Score 5")).toBeVisible()
  await click("Close")
  await click("Review location")
  await click("Map · West Terminal")
  await expect(page.locator(".rank").nth(1)).toHaveAttribute(
    "aria-pressed",
    "true"
  )
  await click("Map · South Quay")
  await click("Inspect Twin dock cranes")
  await click("Accept clue")
  await click("Trail")
  await click("Review outside access")
  await click("Allow for this investigation")
  await click("Withdraw outside access")
  await page.locator(".scroll").evaluate((el) => (el.scrollTop = 0))
  await click("Switch theme")
  await capture("trail")
  await click("Switch theme")
  await page.locator(".tabs button").first().click()
  await click("Confirm location")
  await capture("bundle")
  await click("Confirm and add to report")
  await click("Agents")
  await capture("plan")
  await click("Review approval")
  await click("Approve and run")
  await click("Simulate round")
  await click("Pause")
  await click("Review")
  await click("Agents")
  await click("Resume")
  await click("Simulate round")
  await click("Simulate round")
  await capture("finding")
  await page.locator(".cite").last().click()
  await expect(page.locator("dialog pre")).toContainText("@quaylog")
  await page.keyboard.press("Escape")
  await click("Graph")
  await expect(button("@quaylog")).toHaveCount(0)
  await click("Agents")
  await click("Accept into graph")
  await click("Graph")
  await expect(button("@quaylog")).toBeVisible()
  await capture("graph")
  await click("Timeline")
  await capture("timeline")
  await click("Watch")
  await capture("watch")
  await page.getByRole("slider").press("Home")
  await expect(page.getByText("Outside area")).toBeVisible()
  await click("Report")
  await expect(page.locator("article")).toContainText("@quaylog")
  await capture("report")
  await page.keyboard.press("Control+k")
  await page.getByRole("searchbox").fill("capture.txt")
  await page.keyboard.press("Enter")
  await expect(page.locator("pre")).toContainText("@quaylog")
  await page.reload()
  await page.setViewportSize({ width: 1280, height: 720 })
  for (const name of [
    "Review",
    "Evidence",
    "Agents",
    "Graph",
    "Timeline",
    "Watch",
    "Report",
    "Locate",
  ]) {
    await click(name)
    const overflow = await page
      .locator("main,.scroll")
      .evaluateAll((items) => items.some((e) => e.scrollWidth > e.clientWidth))
    expect(overflow, name).toBe(false)
  }
  await expect(button("Confirm location")).toBeInViewport({ ratio: 1 })
  await click("Reject")
  await click("Reject candidate")
  await expect(page.locator(".rank").first()).toContainText("Rejected")
  expect(problems).toEqual([])
} finally {
  await browser.close()
}
