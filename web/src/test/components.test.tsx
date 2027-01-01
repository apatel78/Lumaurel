// @vitest-environment jsdom
import { act } from "react"
import { createRoot, type Root } from "react-dom/client"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import type { Account, Txn } from "../api"
import { MonthBars, MonthSwitch } from "../components/Bits"
import { CategoryPill } from "../components/Transactions"
import { FoldCard } from "../components/Fold"
import { Sidebar } from "../components/Sidebar"
import { Grip, SortableList } from "../components/Sortable"
import { owedAcross } from "../components/Cards"
import { limitsLine } from "../pages/Spending"
import { setDemo } from "../format"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
let el: HTMLDivElement
let root: Root
const render = (node: React.ReactNode) => act(() => root.render(node))
beforeEach(() => {
  el = document.createElement("div")
  document.body.append(el)
  root = createRoot(el)
})
afterEach(() => {
  act(() => root.unmount())
  el.remove()
  setDemo(false)
})

const txn = (over: Partial<Txn>): Txn => ({
  id: "t", date: "2026-12-01", title: "Rent", description: "RENT", text: "Rent", account: "Checking", amount_cents: -100, pending: false, kind: "expense",
  category_id: null, needs_review: true, split_count: 0, merchant: "Rent", display_name: null, alias: null, trip_id: null, trip_name: null,
  category_locked: false, note: null, ...over,
})

describe("MonthBars", () => {
  const points: [string, number][] = [["2026-10-01", 1000], ["2026-11-01", 3000], ["2026-12-01", 2000]]
  it("highlights the chosen month and reports clicks", () => {
    const pick = vi.fn()
    render(<MonthBars points={points} selected="2026-11" onPick={pick} label="Spending" />)
    const bars = el.querySelectorAll(".mbar")
    expect(bars).toHaveLength(3)
    expect(bars[1].classList.contains("on")).toBe(true)
    expect(el.querySelector(".mbar.on .tip")?.textContent).toBe("$30")
    act(() => (bars[2] as HTMLButtonElement).click())
    expect(pick).toHaveBeenCalledWith("2026-12")
  })
  it("scales bar heights to the biggest month", () => {
    render(<MonthBars points={points} label="Spending" />)
    const heights = [...el.querySelectorAll<HTMLElement>(".mbar .col")].map((c) => c.style.height)
    expect(heights.map((h) => Math.round(parseFloat(h)))).toEqual([33, 100, 67])
  })
  it("describes itself for screen readers", () => {
    render(<MonthBars points={points} label="Spending" />)
    expect(el.querySelector(".mbars")?.getAttribute("aria-label")).toContain("Nov $30")
  })
})

describe("MonthSwitch", () => {
  it("can't go past the current month", () => {
    const change = vi.fn()
    render(<MonthSwitch monthKey="2026-12" label="December 2026" current onChange={change} />)
    const [prev, next] = el.querySelectorAll("button")
    expect(next.getAttribute("aria-disabled")).toBe("true")
    act(() => next.click())
    expect(change).not.toHaveBeenCalled()
    act(() => prev.click())
    expect(change).toHaveBeenCalledWith("2026-11")
  })
})

describe("CategoryPill", () => {
  const cats = [
    { id: 1, key: "housing", name: "Housing", kind: "expense" as const, color: "#8b5cf6", icon: null },
    { id: 2, key: null, name: "Pets", kind: "expense" as const, color: "#22aa66", icon: "🐶" },
  ]
  it("asks for a category when one is needed", () => {
    render(<CategoryPill t={txn({})} cats={cats} />)
    expect(el.textContent).toBe("Choose category")
  })
  it("says nothing about a trade, which has no category to miss", () => {
    render(<CategoryPill t={txn({ kind: "investment", needs_review: false })} cats={cats} />)
    expect(el.textContent).toBe("")
    render(<CategoryPill t={txn({ kind: "expense", needs_review: false })} cats={cats} />)
    expect(el.textContent).toBe("No category")
  })
  it("shows the category, or the split", () => {
    render(<CategoryPill t={txn({ category_id: 1, needs_review: false })} cats={cats} />)
    expect(el.textContent).toBe("Housing")
    render(<CategoryPill t={txn({ split_count: 3 })} cats={cats} />)
    expect(el.textContent).toBe("Split · 3")
  })
  it("shows a category's emoji in place of its color dot", () => {
    render(<CategoryPill t={txn({ category_id: 2, needs_review: false })} cats={cats} />)
    expect(el.textContent).toBe("🐶Pets")
    expect(el.querySelector(".dot")).toBeNull()
    render(<CategoryPill t={txn({ category_id: 1, needs_review: false })} cats={cats} />)
    expect(el.querySelector(".dot")).not.toBeNull()
  })
})

describe("SortableList", () => {
  it("moves a row with the arrow keys on its handle, within the list", () => {
    let order = ["a", "b", "c"]
    const draw = () =>
      render(
        <SortableList items={order.map((id) => ({ id }))} label={(x) => x.id} onOrder={(next) => (order = next.map((x) => x.id))}>
          {(x, grip) => (
            <li key={x.id}>
              <Grip {...grip} />
              {x.id}
            </li>
          )}
        </SortableList>,
      )
    const press = (name: string, key: string) => {
      draw()
      act(() => void el.querySelector(`[aria-label="Move ${name}"]`)!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true })))
    }
    press("a", "ArrowDown")
    expect(order).toEqual(["b", "a", "c"])
    press("b", "ArrowUp")
    expect(order).toEqual(["b", "a", "c"])
    press("c", "ArrowUp")
    expect(order).toEqual(["b", "c", "a"])
  })
})

describe("Sidebar", () => {
  it("names banks that need you, not accounts with nothing new", () => {
    const acct = (id: string, stale: boolean) => ({ id, name: `Acct ${id}`, institution: "Bank", group: "cash" as const, group_label: "", type_label: "", balance_cents: 1, stale })
    const draw = (stale: boolean, attention: string[] = []) =>
      render(<Sidebar page="" accounts={[acct("0", stale)]} attention={attention} uncategorized={0} lastSync="today" syncing={false} onSync={() => {}} demo={false} onToggleDemo={() => {}} />)
    const card = () => el.querySelector(".sync")!.textContent
    draw(false)
    expect(card()).toContain("1 institution · 1 account")
    draw(true)
    expect(card()).not.toMatch(/All current|No new data|Acct 0/)
    expect(el.querySelector(".attention")).toBeNull()
    draw(true, ["Sign in to Bank again"])
    expect(el.querySelector(".attention a")!.getAttribute("href")).toBe("/settings/connections")
  })
  it("says what is behind instead of calling it synced", () => {
    const draw = (attention: string[]) =>
      render(<Sidebar page="" accounts={[{ id: "a", name: "A", institution: "Bank", group: "cash", group_label: "", type_label: "", balance_cents: 1, stale: false }]} attention={attention} uncategorized={0} lastSync="Today, 3:00 AM" syncing={false} onSync={() => {}} demo={false} onToggleDemo={() => {}} />)
    const card = () => el.querySelector(".sync")!.textContent
    draw([])
    expect(card()).toContain("Synced today, 3:00 AM")
    draw(["8 banks last updated Wednesday"])
    expect(card()).toContain("8 banks last updated Wednesday")
    expect(card()).not.toMatch(/synced/i)
    draw(["A", "B", "C", "D"])
    expect([...el.querySelectorAll(".attention a")].map((a) => a.textContent)).toEqual(["A", "B", "And 2 more"])
  })
  const links = (base?: string) => {
    render(<Sidebar page="settings" accounts={[]} uncategorized={0} lastSync="today" syncing={false} onSync={() => {}} demo={false} onToggleDemo={() => {}} base={base} />)
    return [...el.querySelectorAll<HTMLAnchorElement>("a.nv")].map((a) => a.getAttribute("href"))
  }
  it("links within the app by hash", () => {
    expect(links()).toContain("#/accounts")
  })
  it("links back into the app from a settings page", () => {
    const hrefs = links("/app/")
    expect(hrefs).toContain("/app/#/accounts")
    expect(hrefs.every((h) => h?.startsWith("/app/#/"))).toBe(true)
  })
})

describe("Overview and Spending figures", () => {
  const acct = (group: Account["group"], balance_cents: number | null): Account => ({ id: group + balance_cents, name: "x", institution: null, group, group_label: "", type_label: "", balance_cents, stale: false })
  it("counts cards and loans separately, leaving out paid-off ones", () => {
    expect(owedAcross({ accounts: [acct("credit", 100), acct("credit", 0), acct("loans", 5000), acct("cash", 9)] })).toBe("1 card · 1 loan")
    expect(owedAcross({ accounts: [acct("cash", 9)] })).toBe("Nothing owed")
  })
  it("adds up what's left category by category", () => {
    // Going over Dining doesn't use up what's left on Education; unlimited categories don't count.
    expect(limitsLine([{ spent_cents: 15476, limit_cents: 10000 }, { spent_cents: 0, limit_cents: 25050 }, { spent_cents: 185000, limit_cents: null }])).toBe("1 of 2 limits over · ")
  })
})

describe("FoldCard", () => {
  const cards = (
    <>
      <FoldCard id="t-one" title="One" head={<button>Control</button>}>First body</FoldCard>
      <FoldCard id="t-two" title="Two">Second body</FoldCard>
    </>
  )
  const chev = (name: string) => el.querySelector<HTMLButtonElement>(`.fold-chev[aria-label$="${name}"]`)!
  it("hides the body and controls, and every folded card is remembered", () => {
    localStorage.removeItem("lumaurel-accounts-collapsed")
    render(cards)
    act(() => chev("One").click())
    expect(el.textContent).not.toContain("First body")
    expect(el.textContent).not.toContain("Control")
    expect(el.textContent).toContain("Second body")
    act(() => chev("Two").click())
    act(() => root.unmount())
    root = createRoot(el)
    render(cards)
    expect(el.textContent).toBe("OneTwo")
    act(() => chev("One").click())
    expect(el.textContent).toContain("First body")
    expect(el.textContent).not.toContain("Second body")
    localStorage.removeItem("lumaurel-accounts-collapsed")
  })
})
