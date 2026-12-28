// @vitest-environment jsdom
import { act } from "react"
import { createRoot, type Root } from "react-dom/client"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import App from "../App"
import { api, type Category, type Txn } from "../api"
import { GetStarted, overWhat } from "../components/Cards"
import { ReviewByMerchant } from "../components/ReviewByMerchant"
import { datesOf } from "../components/Transactions"
import { SplitEditor } from "../components/SplitEditor"
import { TxnPanel } from "../components/TxnPanel"
import { confirmDialog } from "../confirm"
import { costBasis, inCurrency, looksLikeCardPayment, payoff, setDemo, tickLabels } from "../format"
import { Stat } from "../components/Bits"
import { Holdings, payoffLine, periodPhrase } from "../pages/Investments"
import { previewText } from "../pages/Rules"
import { limitsOver, useHashMonth } from "../pages/Spending"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
let el: HTMLDivElement
let root: Root
const render = (node: React.ReactNode) => act(async () => root.render(node))
const button = (text: string) => [...document.querySelectorAll("button")].find((b) => b.textContent === text)!
beforeEach(() => {
  el = document.createElement("div")
  document.body.append(el)
  root = createRoot(el)
  // jsdom has dialogs without the modal methods.
  HTMLDialogElement.prototype.showModal = function () {
    this.setAttribute("open", "")
  }
  HTMLDialogElement.prototype.close = function () {
    this.removeAttribute("open")
    this.dispatchEvent(new Event("close"))
  }
})
afterEach(() => {
  act(() => root.unmount())
  document.body.innerHTML = ""
  setDemo(false)
  location.hash = ""
  vi.unstubAllGlobals()
})

const txn = (over: Partial<Txn>): Txn => ({
  id: "t", date: "2026-12-01", title: "Card", description: "PAYMENT THANK YOU", text: "Payment Thank You", account: "Card", amount_cents: 5000, pending: false, kind: "income",
  category_id: null, needs_review: true, split_count: 0, merchant: "Card", display_name: null, alias: null, trip_id: null, trip_name: null,
  category_locked: false, note: null, ...over,
})
const transfer = { id: 9, key: "transfer", name: "Transfer", kind: "transfer", color: "#000", icon: null } as unknown as Category

describe("loan payoff", () => {
  it("counts months and interest, and says when the payment is too small", () => {
    expect(payoff(120_000, 0, 10_000)).toEqual({ months: 12, interest_cents: 0 })
    const p = payoff(1_000_000, 600, 50_000)!
    expect(p.months).toBe(22)
    expect(p.interest_cents).toBeGreaterThan(50_000)
    expect(payoff(1_000_000, 1200, 10_000)).toBeNull()
  })
  it("describes it from the typed payment, else the recent average", () => {
    expect(payoffLine(130_000, { rate_bps: 0, average_payment_cents: 10_000 })).toBe("paid off in 1 year 1 month, $0 more in interest")
    expect(payoffLine(1_000_000, { rate_bps: 2400, payment_cents: 100 })).toBe("the payment doesn't cover the interest")
    expect(payoffLine(1000, {})).toBeNull()
  })
})

describe("period and axis wording", () => {
  it("says since when, once the balances don't go back the whole period", () => {
    expect(periodPhrase("3M", "2026-12-18", "2026-12-21")).toBe("Since Dec 18")
    expect(periodPhrase("3M", "2026-09-21", "2026-12-21")).toBe("Over the last 3 months")
    expect(periodPhrase("1M", "2026-11-24", "2026-12-21")).toBe("Over the last month")
    expect(periodPhrase("YTD", "2026-01-02", "2026-12-21")).toBe("So far this year")
    expect(periodPhrase("1Y", "2026-03-01", "2026-12-21")).toBe("Since Mar 1")
    expect(periodPhrase("ALL", "2026-03-01", "2026-12-21")).toBe("Since Mar 1")
  })
  it("labels chart lines so no two read the same", () => {
    expect(tickLabels([110_200, 110_400, 110_600])).toEqual(["1,102", "1,104", "1,106"])
    expect(tickLabels([400_000, 450_000, 500_000])).toEqual(["4.0K", "4.5K", "5.0K"])
    expect(tickLabels([0, 5_000_000, 10_000_000])).toEqual(["0K", "50K", "100K"])
    expect(tickLabels([0, 5_000, 10_000])).toEqual(["0", "50", "100"])
    expect(tickLabels([100_000_000, 100_500_000])).toEqual(["1.000M", "1.005M"])
  })
  it("offers to type a cost only where the institution sends none", async () => {
    const h = (id: number, more: object) => ({ id, symbol: `S${id}`, name: `N${id}`, type: "crypto", quantity: "2", price_cents: 100, value_cents: 200, cost_basis_cents: null, gain_cents: null, period_change_cents: null, accounts: ["A"], as_of: "2026-12-21", ...more })
    const list = [h(1, {}), h(2, { cost_basis_cents: 150, cost_from: "deposits" }), h(3, { cost_basis_cents: 150 }), h(4, { type: "cash" })]
    const names = () => [...document.querySelectorAll(".cost-btn")].map((b) => b.textContent)
    await render(<Holdings d={{ holdings: list }} period={false} scope="account" onCost={async () => true} />)
    expect(names()).toEqual(["Add cost", "≈$1.50"])
    await render(<Holdings d={{ holdings: list }} />)
    expect(names()).toEqual([])
  })
})

describe("money helpers", () => {
  it("totals cost basis over holdings that have one, leaving cash out", () => {
    const h = (type: string, value_cents: number, cost_basis_cents: number | null) => ({ type, value_cents, cost_basis_cents })
    expect(costBasis([h("stock", 300, 200), h("etf", 500, null), h("cash", 100, null)])).toEqual({ cost_cents: 200, gain_cents: 100, missing: 1 })
    expect(costBasis([h("cash", 1, 1)])).toBeNull()
  })
  it("converts at your own rate", () => expect(inCurrency(10_000, "EUR", 0.92)).toBe("€92.00"))
  it("adds up what's over the limits", () => expect(limitsOver([{ spent_cents: 150, limit_cents: 100 }, { spent_cents: 50, limit_cents: 100 }, { spent_cents: 9, limit_cents: null }])).toBe(50))
  it("spots card payments", () => {
    for (const s of ["AUTOPAY PAYMENT", "Payment - Thank You", "CHASE CREDIT CARD EPAY"]) expect(looksLikeCardPayment(s), s).toBe(true)
    expect(looksLikeCardPayment("COFFEE SHOP")).toBe(false)
  })
  it("lists what a rule would change", () => {
    const text = previewText(3, [{ date: "2026-01-02", title: "Netflix", amount_cents: -1549, category: "Dining" }])
    expect(text).toContain("changes 3 transactions")
    expect(text).toContain("Netflix · −$15.49 → Dining")
    expect(text).toContain("and 2 more")
    expect(previewText(1, [{ date: "2026-01-02", title: "Netflix", amount_cents: -1549, category: "Dining", also: ["Travel", "Health"] }])).toContain("→ Dining, also in Travel, Health")
  })
})

describe("screens", () => {
  it("says how far back a young net worth goes", () => {
    expect(overWhat([["2026-10-05", 1]], "2026-12-19")).toBe("since Oct 5")
    expect(overWhat([["2025-12-19", 1]], "2026-12-19")).toBe("over 12 months")
  })
  it("offers a way to start, including the demo", async () => {
    const demo = vi.fn()
    await render(<GetStarted onDemo={demo} />)
    expect(el.querySelector('a[href="/settings/connections"]')).not.toBeNull()
    await act(async () => button("Try demo").click())
    expect(demo).toHaveBeenCalled()
  })
  it("shows holdings on an account without the period column", async () => {
    const h = { id: 1, symbol: "VTI", name: "Index", type: "etf", quantity: "1", price_cents: 100, value_cents: 100, cost_basis_cents: 50, gain_cents: 50, period_change_cents: null, accounts: ["IRA"], as_of: "2026-12-01" }
    await render(<Holdings d={{ holdings: [h] }} period={false} />)
    expect(el.textContent).toContain("VTI")
    expect(el.textContent).not.toContain("This period")
  })
  it("shows cost, share of the account and total gain on holdings, without the old gain column", async () => {
    const h = { id: 1, symbol: "VTI", name: "Index", type: "etf", quantity: "10", price_cents: 15000, value_cents: 150000, cost_basis_cents: 100000, gain_cents: 50000, period_change_cents: null, accounts: ["My IRA"], as_of: "2026-12-01" }
    await render(<Holdings d={{ holdings: [h] }} period={false} scope="account" />)
    for (const t of ["Avg cost", "Cost basis", "% of account", "Total gain/loss", "% gain/loss"]) expect(el.textContent).toContain(t)
    expect(el.textContent).not.toContain("Gain vs cost")
    // $1,000 paid for 10 shares is $100 each; $500 on $1,000 is +50%.
    expect(el.textContent).toContain("$100")
    expect(el.textContent).toContain("+50.00%")
    expect(el.textContent).toContain("100.00%")
    // On the account's own page the account name isn't repeated under the holding.
    expect(el.textContent).not.toContain("My IRA")
  })
  it("sorts holdings by a column and folds the card away", async () => {
    const mk = (id: number, symbol: string, value: number) => ({ id, symbol, name: symbol, type: "stock", quantity: "1", price_cents: value, value_cents: value, cost_basis_cents: null, gain_cents: null, period_change_cents: null, accounts: ["A"], as_of: "2026-12-01" })
    await render(<Holdings d={{ holdings: [mk(1, "AAA", 100), mk(2, "BBB", 300), mk(3, "CCC", 200)] }} />)
    const order = () => [...el.querySelectorAll(".ticker")].map((x) => x.textContent)
    await act(async () => void [...el.querySelectorAll<HTMLButtonElement>(".sort-btn")].find((b) => b.textContent!.startsWith("Value"))!.click())
    expect(order()).toEqual(["BBB", "CCC", "AAA"])
    await act(async () => void [...el.querySelectorAll<HTMLButtonElement>(".sort-btn")].find((b) => b.textContent!.startsWith("Value"))!.click())
    expect(order()).toEqual(["AAA", "CCC", "BBB"])
    await act(async () => void el.querySelector<HTMLButtonElement>(".fold-chev")!.click())
    expect(el.querySelector("table")).toBeNull()
    await act(async () => void el.querySelector<HTMLButtonElement>(".fold-chev")!.click())
    expect(el.querySelector("table")).not.toBeNull()
  })
  it("suggests Transfers for a card payment", async () => {
    const set = vi.spyOn(api, "setCategory").mockResolvedValue({ message: "ok" } as never)
    vi.stubGlobal("fetch", vi.fn(async () => new Response("{}")))
    await render(<TxnPanel t={txn({})} categories={[transfer]} trips={[]} onClose={() => {}} run={async () => true} />)
    await act(async () => button("File as a transfer").click())
    expect(set).toHaveBeenCalledWith("t", 9, false)
  })
  it("leaves a split with Escape without closing the panel", async () => {
    const cancel = vi.fn()
    const outer = vi.fn()
    window.addEventListener("keydown", outer)
    await render(<SplitEditor t={txn({})} categories={[transfer]} onCancel={cancel} run={async () => true} />)
    await act(async () => void el.querySelector("input")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })))
    expect(cancel).toHaveBeenCalled()
    expect(outer).not.toHaveBeenCalled()
    window.removeEventListener("keydown", outer)
  })
  it("goes back to this month when the tab is tapped again", async () => {
    location.hash = "#/spending?month=2026-01"
    let month: string | undefined
    function Probe() {
      month = useHashMonth()[0]
      return null
    }
    await render(<Probe />)
    expect(month).toBe("2026-01")
    await act(async () => {
      location.hash = "#/spending"
      window.dispatchEvent(new HashChangeEvent("hashchange"))
    })
    expect(month).toBeUndefined()
  })
  it("keeps line breaks in a confirmation", async () => {
    const answer = confirmDialog("one\ntwo")
    expect(document.querySelector("p")!.style.whiteSpace).toBe("pre-line")
    button("Cancel").click()
    expect(await answer).toBe(false)
  })
  it("offers a third choice when asked (link a bank again anyway)", async () => {
    const answer = confirmDialog("Fidelity is already linked", { confirm: "Add more accounts", danger: false, alt: "Link again anyway" })
    expect([...document.querySelectorAll(".confirm-actions button")].map((b) => b.textContent)).toEqual(["Cancel", "Link again anyway", "Add more accounts"])
    button("Link again anyway").click()
    expect(await answer).toBe("alt")
  })
})

describe("sending", () => {
  it("sends a double-click once, and again after it answers", async () => {
    const fetch = vi.fn(async () => new Response('{"message":"ok"}'))
    vi.stubGlobal("fetch", fetch)
    await Promise.all([api.rerunRules(), api.rerunRules()])
    expect(fetch).toHaveBeenCalledTimes(1)
    await api.rerunRules()
    expect(fetch).toHaveBeenCalledTimes(2)
  })
  it("reads a preview's count and rows", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response('{"message":"2","changes":[{"title":"x"}]}')))
    expect(await api.previewRule(null, { pattern: "x" })).toEqual({ count: 2, changes: [{ title: "x" }] })
  })
})

describe("demo mode", () => {
  it("stays on if only the cookie survived", async () => {
    localStorage.clear()
    document.cookie = "lumaurel_demo=1; path=/"
    vi.resetModules()
    const fresh = await import("../format")
    expect(fresh.isDemo()).toBe(true)
    expect(localStorage.getItem(fresh.DEMO_KEY)).toBe("1")
    fresh.setDemo(false)
  })
  it("names the tab, asks before showing real numbers, and greets an empty app", async () => {
    const overview = { accounts: [], categories: [], uncategorized: 0, last_sync_label: "never", today: "2026-12-19", month: { start: "2026-12-01", label: "December 2026" } }
    vi.stubGlobal("fetch", vi.fn(async (url: string) => new Response(JSON.stringify(url.includes("overview") ? overview : { rows: [], trips: [], count: 0 }))))
    setDemo(true)
    await render(<App />)
    await act(async () => new Promise((r) => setTimeout(r, 20)))
    expect(document.title).toBe("DEMO · Overview · Lumaurel")
    expect(el.textContent).toContain("Get started")
    // No empty transaction table or sync box before there's an account.
    expect(el.querySelector("table")).toBeNull()
    expect(el.querySelector(".month-switch, input[type=search]")).toBeNull()
    expect(el.textContent).not.toContain("Sync now")
    await act(async () => button("Show real numbers").click())
    expect(document.querySelector(".confirm-dialog")?.textContent).toContain("real numbers")
    await act(async () => button("Cancel").click())
    expect(el.querySelector(".demo-banner")).not.toBeNull()
    setDemo(false)
  })
  it("says when the accounts are sample data", async () => {
    const overview = { accounts: [], categories: [], uncategorized: 0, last_sync_label: "never", today: "2026-12-19", month: { start: "2026-12-01", label: "December 2026" }, sample: true }
    vi.stubGlobal("fetch", vi.fn(async (url: string) => new Response(JSON.stringify(url.includes("overview") ? overview : { rows: [], trips: [], count: 0 }))))
    setDemo(false)
    await render(<App />)
    await act(async () => new Promise((r) => setTimeout(r, 20)))
    expect(el.querySelector(".demo-banner")!.textContent).toBe("Sample data: these accounts and transactions are made up. Start with your own")
  })
})

describe("top card percentage", () => {
  it("shows a pill in the same tone, and none when the percentage isn't known", async () => {
    await render(<Stat label="Change" value="−$50.00" tone="bad" rate={-0.05} />)
    expect(el.querySelector(".rate")!.textContent).toBe("−5.0%")
    expect(el.querySelector(".rate")!.classList.contains("bad")).toBe(true)
    await render(<Stat label="Change" value="—" rate={null} />)
    expect(el.querySelector(".rate")).toBeNull()
  })
})

describe("reviewing and dates", () => {
  it("offers a merchant's category from Recurring and saves only when told", async () => {
    const rows = [txn({ id: "a" }), txn({ id: "b" })]
    vi.spyOn(api, "review").mockResolvedValue({
      groups: [{ payee: "PRIME", name: "Prime", count: 2, total_cents: -200, first_date: "2026-12-01", last_date: "2026-12-02", suggestion: { category_id: 9, from: "Amazon Prime" }, rows }],
    })
    const save = vi.fn(async () => true)
    const ignore = vi.fn(async () => true)
    await render(<ReviewByMerchant cats={[transfer]} version="1" onSave={save} onIgnore={ignore} />)
    expect(el.textContent).toContain("Same as Amazon Prime in Recurring")
    expect(save).not.toHaveBeenCalled()
    await act(async () => el.querySelector<HTMLButtonElement>(".review-name")!.click())
    await act(async () => el.querySelector<HTMLInputElement>(".review-list input")!.click())
    await act(async () => button("Save 1").click())
    expect(save).toHaveBeenCalledWith(["b"], 9, false, [])
    await act(async () => button("Ignore 1").click())
    expect(ignore).toHaveBeenCalledWith(["b"], false)
  })
  it("changes whether an ignored merchant's new ones are ignored", async () => {
    vi.spyOn(api, "review").mockResolvedValue({
      groups: [{ payee: "SHOP", name: "Shop", count: 1, total_cents: -100, first_date: "2026-12-01", last_date: "2026-12-01", suggestion: null, new_ones_too: true, rows: [txn({ id: "a" })] }],
    })
    const yes = vi.fn(async () => true)
    const newOnes = vi.fn(async () => true)
    await render(<ReviewByMerchant cats={[transfer]} version="1" onSave={yes} onIgnore={yes} onRestore={yes} onNewOnes={newOnes} />)
    const box = el.querySelector<HTMLInputElement>(".check input")!
    expect(box.checked).toBe(true)
    await act(async () => box.click())
    expect(newOnes).toHaveBeenCalledWith("SHOP", false)
  })
  it("turns a date choice into days", () => {
    const now = new Date(2026, 0, 15)
    expect(datesOf({ key: "" }, now)).toEqual({})
    expect(datesOf({ key: "month" }, now)).toEqual({ from: "2026-01-01" })
    expect(datesOf({ key: "last" }, now)).toEqual({ from: "2025-12-01", to: "2025-12-31" })
    expect(datesOf({ key: "90" }, now)).toEqual({ from: "2025-10-18" })
    expect(datesOf({ key: "custom", from: "2026-01-02", to: "" }, now)).toEqual({ from: "2026-01-02", to: undefined })
  })
})
