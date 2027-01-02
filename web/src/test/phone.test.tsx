// @vitest-environment jsdom
import { act } from "react"
import { createRoot, type Root } from "react-dom/client"
import { afterEach, beforeEach, expect, it, vi } from "vitest"

// The width is read as the module loads, so it's set first.
window.matchMedia = ((q: string) => ({ matches: q.includes("640"), addEventListener: () => {}, removeEventListener: () => {} })) as unknown as typeof window.matchMedia
const { Transactions } = await import("../components/Transactions")
const { AccountsPage } = await import("../pages/Accounts")
const { Fresh } = await import("../components/Bits")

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

it("says on Overview that balances are current, and leaves it to the warning when they aren't", async () => {
  const acct = { id: "a", name: "A", institution: "Bank", group: "cash" as const, group_label: "", type_label: "", balance_cents: 1, stale: false }
  const draw = async (o: object) => {
    await act(async () => root.render(<Fresh o={{ accounts: [acct], attention: [], last_sync_label: "Today, 3:11 AM", ...o }} />))
    return el.textContent
  }
  expect(await draw({})).toBe("Balances updated today, 3:11 AM")
  expect(await draw({ last_sync_label: "Yesterday, 3:11 AM" })).toBe("Balances updated yesterday, 3:11 AM")
  expect(await draw({ attention: ["A last updated Wednesday"] })).toBe("")
  expect(await draw({ last_sync_label: "Never" })).toBe("")
  expect(await draw({ accounts: [{ ...acct, is_manual: true }] })).toBe("")
})

it("marks the accounts that are current only while another is behind", async () => {
  const n = new Date()
  const today = `${n.getFullYear()}-${String(n.getMonth() + 1).padStart(2, "0")}-${String(n.getDate()).padStart(2, "0")}`
  const acct = (id: string, more = {}) => ({ id, name: id, source_name: id, group: "cash", account_type: "checking", type_label: "Checking", balance_cents: 100, stale: false, hidden: false, source: "Plaid", updated_on: today, ...more })
  const draw = async (attention: string[], version: number) => {
    const d = { groups: [{ key: "cash", label: "Cash", total_cents: 200, accounts: [acct("Linked"), acct("Cash jar", { is_manual: true })] }], hidden: [], closed: [], duplicates: [], types: [], last_sync_label: "Today, 3:11 AM", attention, today }
    vi.stubGlobal("fetch", async () => new Response(JSON.stringify(d), { headers: { "content-type": "application/json" } }))
    await act(async () => root.render(<AccountsPage {...({ version, run: () => {} } as unknown as Parameters<typeof AccountsPage>[0])} />))
    await act(async () => new Promise((r) => setTimeout(r, 10)))
    return [...el.querySelectorAll(".rec .s")].map((s) => s.textContent!.includes("Updated today"))
  }
  expect(await draw([], 1)).toEqual([false, false])
  expect(await draw(["8 banks last updated Wednesday"], 2)).toEqual([true, false])
})

it("keeps a list open under Export in the phone's filters, so the first tap isn't lost", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.setAttribute("open", "")
  }
  await act(async () => root.render(<Transactions accounts={[]} categories={[]} uncategorized={0} query="" version={0} onChanged={() => {}} full today="2026-12-22" />))
  await click(/^Filters/)
  await click(/^All types/)
  const link = [...document.querySelectorAll("dialog.sheet a")].find((a) => a.textContent === "Export")!
  const open = () => document.querySelector("dialog.sheet .filter-pop") !== null
  await act(async () => void link.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })))
  await act(async () => void link.dispatchEvent(new FocusEvent("focusin", { bubbles: true })))
  expect(open()).toBe(true)
  await act(async () => void document.querySelector("dialog.sheet h2")!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })))
  expect(open()).toBe(false)
})
