// @vitest-environment jsdom
// The back arrows' "where you came from" memory lives in static/theme.js (shared by every page).
import { beforeEach, describe, expect, it } from "vitest"

import code from "../../../static/theme.js?raw"
type Trail = { record: () => void; previous: () => { url: string; index: number } | null }
const trail = () => (window as unknown as { lumaurelTrail: Trail }).lumaurelTrail

/** Opens a page the way a click or typed address would, then lets the script note it. */
const visit = (url: string) => {
  history.pushState({}, "", url)
  trail().record()
}

beforeEach(() => {
  sessionStorage.clear()
  history.replaceState({}, "", "/app/#/settings")
  new Function(code)()
})

describe("back arrows", () => {
  it("go back to the page you came from, not always the same parent", () => {
    visit("/app/#/accounts")
    visit("/settings/connections")
    expect(trail().previous()?.url).toBe("/app/#/accounts")

    // The same page reached from Settings goes back to Settings.
    sessionStorage.clear()
    history.replaceState({}, "", "/app/#/settings")
    new Function(code)()
    visit("/settings/connections")
    expect(trail().previous()?.url).toBe("/app/#/settings")
  })

  it("know nothing when a page was opened directly, so the arrow's own link is used", () => {
    sessionStorage.clear()
    history.replaceState({}, "", "/settings/connections")
    new Function(code)()
    expect(trail().previous()).toBeNull()
  })

  it("ignore queries and reloads of the same page", () => {
    visit("/app/#/spending?month=2026-11")
    visit("/app/#/spending?month=2026-10")
    visit("/app/#/spending/12?from=categories")
    expect(trail().previous()?.url).toBe("/app/#/spending?month=2026-10")
    // Going back and forth between two pages doesn't pile up.
    visit("/app/#/spending?month=2026-10")
    visit("/app/#/spending/12")
    expect(JSON.parse(sessionStorage.getItem("lumaurel-trail") ?? "[]").length).toBeLessThanOrEqual(3)
  })

  it("never point at sign-in pages or somewhere off the site", () => {
    visit("/login")
    visit("/app/#/accounts")
    expect(trail().previous()?.url).toBe("/app/#/settings")
    sessionStorage.setItem("lumaurel-trail", JSON.stringify(["//evil.example/x", "https://evil.example", "/app/#/accounts"]))
    history.replaceState({}, "", "/settings/connections")
    expect(trail().previous()?.url).toBe("/app/#/accounts")
  })
})
