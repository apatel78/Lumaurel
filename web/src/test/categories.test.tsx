// @vitest-environment jsdom
import { act } from "react"
import { createRoot, type Root } from "react-dom/client"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { api, type Category, type Overview } from "../api"
import { CATEGORY_MADE, CategorySelect } from "../components/CategorySelect"
import { lastEmoji } from "../components/CategoryMark"
import { wouldBe } from "../pages/Rules"
import { CategoriesPage } from "../pages/Settings"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
let el: HTMLDivElement
let root: Root
const render = (node: React.ReactNode) => act(async () => root.render(node))
beforeEach(() => {
  // jsdom has no popovers: showing one just stops hiding it.
  HTMLElement.prototype.showPopover = function () {
    this.removeAttribute("popover")
  }
  el = document.createElement("div")
  document.body.append(el)
  root = createRoot(el)
})
afterEach(async () => {
  await act(async () => root.unmount())
  el.remove()
  vi.restoreAllMocks()
  vi.useRealTimers()
})

const cat = (id: number, name: string, kind: Category["kind"] = "expense", more: Partial<Category> = {}): Category => ({ id, key: null, name, kind, color: "#338ced", icon: "🐶", ...more })
const cats = [cat(1, "Dining"), cat(2, "Travel"), cat(3, "Paycheck", "income"), cat(4, "Old", "expense", { archived: true }), cat(5, "Transfer", "transfer")]
const opener = () => el.querySelector<HTMLButtonElement>("button")!
const options = () => [...document.querySelectorAll('[role="option"]')].map((o) => o.querySelector(".grow")!.textContent)
const key = (k: string, on: Element = document.activeElement!) => act(async () => on.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true })))
const type = (box: HTMLInputElement, value: string) =>
  act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(box, value)
    box.dispatchEvent(new Event("input", { bubbles: true }))
  })

describe("the category menu", () => {
  it("finds a category as you type, even with emojis, and gives the keyboard back", async () => {
    const pick = vi.fn()
    await render(<CategorySelect cats={cats} value={1} label="Category" none="No category" onChange={pick} />)
    expect(opener().getAttribute("aria-label")).toBe("Category: Dining")
    await key("t", opener())
    // Travel starts with it, so it comes before nothing else; archived ones stay out.
    expect(options()).toEqual(["Travel", "Transfer", "New category “t”"])
    await key("Enter")
    expect(pick).toHaveBeenCalledWith(2)
    expect(document.querySelector(".pop")).toBeNull()
    expect(document.activeElement).toBe(opener())
  })
  it("walks with the arrow keys, clears with No category, and Escape changes nothing", async () => {
    const pick = vi.fn()
    const outside = vi.fn()
    window.addEventListener("keydown", outside)
    await render(<CategorySelect cats={cats} value={1} label="Category" none="No category" onChange={pick} />)
    await act(async () => opener().click())
    expect(options()).toEqual(["No category", "Dining", "Travel", "Paycheck", "Transfer", "New category"])
    outside.mockClear()
    await key("Escape")
    // The panel or form around it doesn't hear it.
    expect(outside).not.toHaveBeenCalled()
    expect(pick).not.toHaveBeenCalled()
    await act(async () => opener().click())
    await key("ArrowUp")
    await key("Enter")
    expect(pick).toHaveBeenCalledWith(null)
    window.removeEventListener("keydown", outside)
  })
  it("offers only the kinds that fit, in the order asked for", async () => {
    await render(<CategorySelect cats={cats} value={null} label="Category" kinds={["income", "expense"]} onChange={() => {}} />)
    await act(async () => opener().click())
    expect(options()).toEqual(["Paycheck", "Dining", "Travel", "New category"])
  })
  it("lists one under others once, after the first, saying which", async () => {
    const nested = [cat(1, "Food", "expense"), cat(2, "Pets", "expense"), cat(3, "Dining", "expense", { parent_ids: [1, 2] })]
    await render(<CategorySelect cats={nested} value={null} label="Category" without={[2]} noNew onChange={() => {}} />)
    await act(async () => opener().click())
    expect(options()).toEqual(["Food", "Dining (Food, Pets)"])
  })
  it("makes a new category and picks it, without sending the form around it", async () => {
    const pick = vi.fn()
    const submit = vi.fn((e: React.FormEvent) => e.preventDefault())
    const made = vi.fn()
    window.addEventListener(CATEGORY_MADE, made)
    const create = vi.spyOn(api, "createCategory").mockResolvedValue({ ok: true, message: "Added Pets", id: 9 })
    await render(<form onSubmit={submit}><CategorySelect cats={cats} value={null} label="Category" onChange={pick} /></form>)
    await act(async () => opener().click())
    await type(document.querySelector<HTMLInputElement>('[role="combobox"]')!, "Pets")
    await key("Enter")
    expect(document.querySelector<HTMLInputElement>('.cat-make input')!.value).toBe("Pets")
    await act(async () => document.querySelector<HTMLButtonElement>(".cat-make .btn-accent")!.click())
    expect(create).toHaveBeenCalledWith(expect.objectContaining({ name: "Pets", kind: "expense" }))
    expect(pick).toHaveBeenCalledWith(9)
    expect(made).toHaveBeenCalledTimes(1)
    expect(submit).not.toHaveBeenCalled()
    window.removeEventListener(CATEGORY_MADE, made)
  })
})

describe("the Categories page", () => {
  const full = (id: number, name: string, more: Partial<Category> = {}) => ({ ...cat(id, name, "expense", more), txn_count: 0, rule_count: 0, archived: false, ...more })
  const page = (run: (p: Promise<{ message: string }>) => Promise<boolean>) => <CategoriesPage o={{ categories: [] } as unknown as Overview} version={0} run={run} query="" onChanged={() => {}} />

  it("saves quick moves once, in the order you ended on", async () => {
    vi.spyOn(api, "categories").mockResolvedValue({ categories: [full(1, "A"), full(2, "B"), full(3, "C"), full(4, "D")] } as never)
    const save = vi.spyOn(api, "arrangeCategories").mockResolvedValue({ ok: true, message: "" })
    await render(page(async (p) => (await p, true)))
    vi.useFakeTimers()
    const grip = () => el.querySelector('[aria-label="Move D"]')!
    for (let i = 0; i < 3; i++) await key("ArrowUp", grip())
    expect(save).not.toHaveBeenCalled()
    await act(async () => vi.advanceTimersByTimeAsync(500))
    expect(save.mock.calls).toEqual([[[4, 1, 2, 3]]])
  })
  it("moves one under another among its own, and keeps archived ones apart", async () => {
    vi.spyOn(api, "categories").mockResolvedValue({ categories: [full(1, "Food"), full(2, "Dining", { parent_ids: [1] }), full(3, "Snacks", { parent_ids: [1] }), full(4, "Old", { parent_ids: [1], archived: true })] } as never)
    const save = vi.spyOn(api, "arrangeCategories").mockResolvedValue({ ok: true, message: "" })
    await render(page(async (p) => (await p, true)))
    expect(el.textContent).toContain("In Food")
    vi.useFakeTimers()
    await key("ArrowUp", el.querySelector('[aria-label^="Move Snacks"]')!)
    await act(async () => vi.advanceTimersByTimeAsync(500))
    expect(save.mock.calls).toEqual([[[1, 3, 2]]])
  })
  it("starts each edit from what's saved, and lists archived ones apart", async () => {
    vi.spyOn(api, "categories").mockResolvedValue({ categories: [full(1, "Pets"), full(2, "Gone", { archived: true })] } as never)
    await render(page(async () => true))
    const button = (t: string) => [...el.querySelectorAll("button")].find((b) => b.textContent === t)!
    const name = () => el.querySelector<HTMLInputElement>('li input[aria-label="Name"]')!
    await act(async () => button("Edit").click())
    await type(name(), "Junk")
    await act(async () => button("Cancel").click())
    await act(async () => button("Edit").click())
    expect(name().value).toBe("Pets")
    expect(el.querySelector('[aria-label="Move Gone"]')).toBeNull()
    expect(el.textContent).toContain("Archived")
    expect(el.textContent).toContain("No income categories")
  })
})

it("says what deleting a rule would do", () => {
  expect(wouldBe("2 transactions are now uncategorized")).toBe("2 transactions would be uncategorized")
  expect(wouldBe("3 transactions recategorized, 10 now uncategorized")).toBe("3 transactions would be recategorized, 10 now uncategorized")
  expect(wouldBe("No transactions changed")).toBe("No transactions would change")
})

it("an icon is one emoji, never a word", () => {
  expect(lastEmoji("Petstore")).toBe("")
  expect(lastEmoji("🐶👩‍🍳")).toBe("👩‍🍳")
  expect(lastEmoji("a🇫🇷")).toBe("🇫🇷")
  expect(lastEmoji("1️⃣")).toBe("1️⃣")
})
