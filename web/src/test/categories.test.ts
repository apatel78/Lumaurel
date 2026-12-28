import { describe, expect, it } from "vitest"
import type { Category } from "../api"
import { alsoIn, hiddenText, isShown, partlyShown, show, nest, optionLabel, partlyPicked, pick, pickedText, pickerOrder, possibleChildren, possibleParents, reorder, sharedNote } from "../categories"

const cat = (id: number, name: string, parent_ids: number[] = [], archived = false): Category => ({ id, name, parent_ids, archived, key: null, kind: "expense", color: "#338ced", icon: null })
const cats = [cat(1, "Food"), cat(2, "Going out"), cat(3, "Dining", [1, 2]), cat(4, "Groceries", [1]), cat(5, "Pets"), cat(6, "Old", [], true), cat(7, "Toys", [6])]
const rows = (...ids: (number | null)[]) => ids.map((category_id) => ({ category_id }))

describe("picking categories to show", () => {
  it("takes one out of a ticked parent, and puts it back", () => {
    const without = pick("3", false, ["1"], cats)
    expect(without).toEqual(["1x", "4"])
    expect(pickedText(without, cats)).toBe("Food without Dining")
    expect(partlyPicked("1", without, cats)).toBe(true)
    expect(pick("3", true, without, cats)).toEqual(["1"])
  })
  it("drops what a parent already brings", () => expect(pick("1", true, ["3", "5"], cats)).toEqual(["5", "1"]))
  it("takes a shared one out of both its parents", () => expect(pick("3", false, ["1", "2"], cats).sort()).toEqual(["1x", "2x", "4"]))
  it("says what's picked", () => {
    expect(pickedText(["1x"], cats)).toBe("Food only")
    expect(pickedText(["1", "none"], cats)).toBe("2 categories")
    expect(pickedText(["none"], cats)).toBe("Uncategorized")
  })
})

describe("leaving categories out of Spending", () => {
  it("takes the ones under a parent along, wherever else they are", () => {
    const hidden = show("1", false, [], cats)
    expect(hidden).toEqual(["1", "3", "4"])
    expect(hiddenText(hidden, cats)).toBe("Food")
    expect([isShown("3", hidden, cats), partlyShown("2", hidden, cats), partlyShown("1", hidden, cats)]).toEqual([false, true, false])
    expect(show("1", true, hidden, cats)).toEqual([])
  })
  it("names one or two, and counts more", () => {
    expect(hiddenText(["5", "none"], cats)).toBe("Pets and Uncategorized")
    expect(hiddenText(["3", "5", "none"], cats)).toBe("3 categories")
  })
})

describe("categories under others", () => {
  it("explains one that counts twice", () => {
    expect(sharedNote(nest(rows(1, 2, 3), cats), cats)).toBe("Dining is in Food and Going out, so it counts in each. Your total counts it once.")
    expect(sharedNote(nest(rows(1, 3, 4), cats), cats)).toBeNull()
  })
  it("puts each once in a picker, after its parent", () => expect(pickerOrder(cats).map((c) => c.id)).toEqual([1, 3, 4, 2, 5, 6, 7]))
  it("moves only the ones dragged among", () => expect(reorder([1, 3, 2, 4, 5], [4, 3])).toEqual([1, 4, 2, 3, 5]))
  it("offers what has none of its own to go under one, the ones there first", () => expect(possibleChildren(cats[0], cats).map((c) => c.id)).toEqual([3, 4, 2, 5, 7].filter((id) => id !== 2)))
  it("lists one under each of its parents", () =>
    expect(nest(rows(1, 2, 3, 4, 5, null), cats).map((n) => [n.row.category_id, n.under.map((u) => u.category_id)])).toEqual([[1, [3, 4]], [2, [3]], [5, []], [null, []]]))
  it("lists one on its own when no parent is there", () => expect(nest(rows(3, 5), cats).map((n) => n.row.category_id)).toEqual([3, 5]))
  it("names its parents in a picker, but not archived ones", () => {
    expect(optionLabel(cats[2], cats)).toBe("Dining (Food, Going out)")
    expect(optionLabel(cats[6], cats)).toBe("Toys")
    expect(alsoIn(cats[2], 1, cats)).toBe(" · Also in Going out")
  })
  it("offers only top-level categories in use as parents", () => expect(possibleParents(cats[4], cats).map((c) => c.id)).toEqual([1, 2]))
})
