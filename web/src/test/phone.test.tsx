// @vitest-environment jsdom
import { act } from "react"
import { createRoot, type Root } from "react-dom/client"
import { afterEach, beforeEach, expect, it, vi } from "vitest"

// The width is read as the module loads, so it's set first.
window.matchMedia = ((q: string) => ({ matches: q.includes("640"), addEventListener: () => {}, removeEventListener: () => {} })) as unknown as typeof window.matchMedia
const { Transactions } = await import("../components/Transactions")

let el: HTMLElement
let root: Root
const row = { id: "a", date: "2026-12-20", title: "Market", kind: "expense", amount_cents: -500, category_id: null, split_count: 0, needs_review: false, pending: false, account: "Checking" }
beforeEach(() => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  vi.stubGlobal("fetch", async (url: string) => new Response(JSON.stringify(url.includes("/trips") ? { trips: [] } : { rows: [row], count: 1, inflow_cents: 0, outflow_cents: -500 }), { headers: { "content-type": "application/json" } }))
  el = document.createElement("div")
  document.body.append(el)
  root = createRoot(el)
})
afterEach(() => (act(() => root.unmount()), el.remove(), vi.unstubAllGlobals()))
const click = (text: RegExp) => act(async () => [...document.querySelectorAll("button")].find((b) => text.test(b.textContent!))!.click())

it("has filters and bulk changes on Transactions, not just on a computer", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.setAttribute("open", "")
  }
  await act(async () => root.render(<Transactions accounts={[]} categories={[]} uncategorized={0} query="" version={0} onChanged={() => {}} full today="2026-12-22" />))
  await click(/^Filters/)
  expect(document.querySelector("dialog.sheet .tx-filters")).not.toBeNull()
  await click(/^Show|^Done/)
  expect(document.querySelector("dialog.sheet")).toBeNull()

  await click(/^Select$/)
  await act(async () => document.querySelector<HTMLElement>(".prow")!.click())
  expect(document.querySelector(".bulk-bar")!.textContent).toContain("1 selected")
  expect(document.querySelector(".bulk-bar .bulk-acts")!.textContent).toMatch(/Set category.*Add to trip/)
  await click(/^Done$/)
  expect(document.querySelector(".bulk-bar")).toBeNull()
})
