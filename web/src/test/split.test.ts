import { describe, expect, it } from "vitest"
import { lineCents, splitStatus } from "../components/SplitEditor"

describe("split lines", () => {
  it("reads dollars the way people type them", () => {
    expect(lineCents("12.50")).toBe(1250)
    expect(lineCents("$1,200")).toBe(120000)
    expect(lineCents(" ")).toBe(0)
    expect(lineCents("-4.10")).toBe(410)
    expect(lineCents("abc")).toBeNaN()
    expect(lineCents("12,50"), "could be 12.50 or 1,250").toBeNaN()
    expect(lineCents("1,234.56")).toBe(123456)
  })

  it("is ready only when two or more lines add up exactly", () => {
    expect(splitStatus(5000, [{ category_id: 1, amount: "50" }, { category_id: "", amount: "" }])).toEqual({ left: 0, wrong: false, missing: false, few: true, same: false, ready: false })
    expect(splitStatus(5000, [{ category_id: 1, amount: "30" }, { category_id: 2, amount: "20.00" }]).ready).toBe(true)
    expect(splitStatus(5000, [{ category_id: 1, amount: "30" }, { category_id: 2, amount: "10" }]).left).toBe(1000)
    expect(splitStatus(5000, [{ category_id: 1, amount: "30" }, { category_id: 2, amount: "30" }]).left).toBe(-1000)
  })

  it("needs a different category on each line", () => {
    const s = splitStatus(5000, [{ category_id: 1, amount: "30" }, { category_id: 1, amount: "20" }])
    expect([s.same, s.ready]).toEqual([true, false])
  })

  it("flags a line with an amount but no category, or a bad amount", () => {
    expect(splitStatus(5000, [{ category_id: 1, amount: "30" }, { category_id: "", amount: "20" }]).missing).toBe(true)
    expect(splitStatus(5000, [{ category_id: 1, amount: "30" }, { category_id: 2, amount: "2o" }]).wrong).toBe(true)
    expect(splitStatus(5000, [{ category_id: 1, amount: "50" }, { category_id: 2, amount: "0" }]).missing).toBe(true)
  })
})
