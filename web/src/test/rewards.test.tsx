// @vitest-environment jsdom
import { act } from "react"
import { createRoot } from "react-dom/client"
import { expect, it, vi } from "vitest"
import { api, type CardRate, type Category, type Overview, type RewardCard } from "../api"
import { BestCards, CardRewards } from "../components/Rewards"
import { back, onlyAt, picks, placePicks, ranked } from "../rewards"

const cat = (id: number, name: string, parent_ids: number[] = []) => ({ id, key: null, name, kind: "expense", color: "#fff", icon: null, parent_ids }) as Category
const rate = (n: number, category_ids: number[], more: Partial<CardRate> = {}): CardRate => ({ rate: n, category_ids, at: "", limit: "", from: null, until: null, ...more })
const card = (id: string, base: number, rates: CardRate[] | null, point_cents = 1): RewardCard => ({ id, name: id, preset: null, point_cents, base, rates })
const [food, dining, travel] = [cat(1, "Food"), cat(2, "Dining", [1]), cat(3, "Travel")]
const today = "2026-12-29"
const order = (cards: RewardCard[], c: Category | null, day = today) => ranked(cards, c, day).map((b) => `${b.card.id} ${back(b.percent)}`)

it("ranks the cards for a category", () => {
  const flat = card("Flat", 2, [])
  const eats = card("Eats", 1, [rate(3, [1])])
  expect(order([flat, eats, card("Unset", 0, null)], dining)).toEqual(["Eats 3%", "Flat 2%"])
  expect(order([flat, eats], travel)).toEqual(["Flat 2%", "Eats 1%"])
  expect(order([flat, eats], null)).toEqual(["Flat 2%", "Eats 1%"])
  // Its own rate comes before the one of what it's under, even a lower one.
  expect(order([card("A", 1, [rate(3, [1]), rate(2, [2])])], dining)).toEqual(["A 2%"])
  // Points at your value for them; a tie goes to the card made for it.
  expect(order([card("Points", 1, [rate(3, [1])], 1.5)], food)).toEqual(["Points 4.5%"])
  expect(order([card("Flat", 3, []), eats], food)[0]).toBe("Eats 3%")
})

it("keeps places and dates apart from a category's usual rate", () => {
  const quarter = card("Quarter", 1, [rate(5, [2], { from: "2027-01-01", until: "2027-03-31" })])
  expect(order([quarter], dining)).toEqual(["Quarter 1%"])
  expect(order([quarter], dining, "2027-01-01")).toEqual(["Quarter 5%"])
  expect(order([quarter], dining, "2027-04-01")).toEqual(["Quarter 1%"])
  const portal = card("Portal", 2, [rate(10, [3], { at: "Their site" })])
  expect(order([portal], travel)).toEqual(["Portal 2%"])
  expect(onlyAt([portal], travel, today, 2).map((b) => b.percent)).toEqual([10])
  expect(onlyAt([portal], travel, today, 10)).toEqual([])
})

it("says which card to use in as few lines as possible", () => {
  const cards = [card("Flat", 2, []), card("Eats", 1, [rate(4, [1]), rate(5, [3], { at: "Their site" })])]
  const lines = picks(cards, [food, travel, dining], today).map((p) => [back(p.best[0].percent), p.best.map((b) => b.card.id), p.categories?.map((c) => c.name)])
  // Dining goes with Food, and Travel is like everything else.
  expect(lines).toEqual([["4%", ["Eats"], ["Food"]], ["2%", ["Flat"], undefined]])
  const places = (list: RewardCard[]) => placePicks(list, [food, travel, dining], today).map((p) => [p.percent, p.place, p.best.map((b) => b.card.id), p.on.map((x) => (typeof x === "string" ? x : x.name))])
  expect(places(cards)).toEqual([[5, "Their site", ["Eats"], ["Travel"]]])
  // One place, one line, without what another card beats there.
  const portal = card("Portal", 1, [rate(10, [3], { at: "Their site: Hotels" }), rate(10, [3], { at: "Their site: Rental cars" })])
  expect(places([...cards, portal])).toEqual([[10, "Their site", ["Portal"], ["Hotels", "Rental cars"]]])
  const other = card("Other", 1, [rate(5, [1, 3], { at: "Their site" })])
  expect(places([portal, other])).toEqual([[10, "Their site", ["Portal"], ["Hotels", "Rental cars"]], [5, "Their site", ["Other"], ["Food"]]])
  expect(picks([card("Unset", 0, null)], [food], today)).toEqual([])
})

it("shows the best card on Spending, and saves your own rates on the account", async () => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const presets = [{ key: "eats", name: "Eats Card", issuer: "Bank", points: false, base: 1, rates: [rate(3, [2])] }]
  vi.spyOn(api, "cards").mockResolvedValue({ today, presets, cards: [Object.assign(card("Eats", 1, [rate(3, [2])]), { preset: "eats" }), card("New", 0, null)] })
  const save = vi.spyOn(api, "saveCard").mockResolvedValue({ message: "Rates saved" } as never)
  const el = document.body.appendChild(document.createElement("div"))
  const root = createRoot(el)
  const run = async (p: Promise<unknown>) => (await p, true)
  const o = { categories: [food, dining, travel] } as unknown as Overview
  await act(async () => root.render(<BestCards o={o} version={0} />))
  expect([...el.querySelectorAll(".best > li")].map((l) => l.textContent)).toEqual(["3%EatsDining", "1%EatsEverything else"])
  const press = (name: string) => act(async () => [...el.querySelectorAll("button")].find((b) => b.textContent === name)!.click())
  await act(async () => root.render(<CardRewards key="a" id="Eats" o={o} version={0} run={run} />))
  await press("Edit")
  await press("Change the rates")
  await press("Save")
  expect(save).toHaveBeenLastCalledWith("Eats", { preset: null, point_cents: 1, base: 1, rates: [rate(3, [2])] })
  // One without a number isn't sent.
  await act(async () => root.render(<CardRewards key="b" id="New" o={o} version={0} run={run} />))
  await press("Add rates")
  await press("Add a rate")
  await press("Save")
  expect(el.querySelector("[role=alert]")!.textContent).toContain("Enter each rate")
  expect(save).toHaveBeenCalledTimes(1)
  act(() => root.unmount())
})
