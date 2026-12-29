// @vitest-environment jsdom
import { act } from "react"
import { createRoot } from "react-dom/client"
import { expect, it, vi } from "vitest"
import type { Overview } from "../api"
import { MonthCard } from "../components/Cards"

it("shows the biggest categories until you pick your own", async () => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const cat = (id: number, name: string) => ({ id, key: null, name, kind: "expense", color: "#fff", icon: null })
  const spend = (category_id: number, spent_cents: number) => ({ category_id, spent_cents, count: 1, limit_cents: null })
  const o = {
    month: { start: "2026-12-01", label: "December 2026", current: true, as_of: "2026-12-20", income_cents: 0, spent_cents: 900, by_category: [spend(1, 600), spend(2, 300)], limits: { 3: 5000 } },
    categories: [cat(1, "Food"), cat(2, "Travel"), cat(3, "Pets")],
    featured: [],
  } as unknown as Overview
  const el = document.body.appendChild(document.createElement("div"))
  const root = createRoot(el)
  const onFeatured = vi.fn()
  const draw = (featured: (number | null)[]) => act(async () => root.render(<MonthCard o={{ ...o, featured }} onFeatured={onFeatured} />))
  const names = () => [...el.querySelectorAll(".meter")].map((m) => m.textContent)
  await draw([])
  expect(names()).toEqual([expect.stringContaining("Food"), expect.stringContaining("Travel")])

  await act(async () => el.querySelector<HTMLElement>(".featured-head button")!.click())
  const tick = (name: string) => act(async () => [...el.querySelectorAll("label")].find((l) => l.textContent!.includes(name))!.querySelector("input")!.click())
  await tick("Food")
  expect(onFeatured).toHaveBeenLastCalledWith([2])
  await tick("Pets")
  expect(onFeatured).toHaveBeenLastCalledWith([1, 2, 3])

  // One with nothing spent still shows, with its limit.
  await draw([3])
  expect(names()).toEqual([expect.stringMatching(/Pets\$0 of \$50/)])
  await act(async () => [...el.querySelectorAll("button")].find((b) => b.textContent!.includes("biggest"))!.click())
  expect(onFeatured).toHaveBeenLastCalledWith([])
  act(() => root.unmount())
})
