// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest"
import { addMonths, categoryColor, compact, dateRange, dollars, money, pct, setDemo, setRounded, signed, toInput } from "../format"

afterEach(() => setDemo(false))

describe("money formatting", () => {
  it("shows cents only when there are some", () => {
    expect(dollars(123456)).toBe("$1,234.56")
    expect(money(123456)).toBe("$1,234.56")
    expect(money(-5)).toBe("-$0.05")
  })
  it("uses a true minus sign for signed amounts", () => {
    expect(signed(-2500)).toBe("−$25")
    expect(signed(2500)).toBe("+$25")
    expect(signed(0)).toBe("+$0")
    expect(signed(-250000, dollars)).toBe("−$2,500")
  })
  it("abbreviates big numbers", () => {
    expect(compact(11786700)).toBe("$117.9K")
    expect(compact(250000000)).toBe("$2.50M")
    expect(compact(4200)).toBe("$42")
    expect(compact(-11786700)).toBe("$-117.9K")
  })
  it("formats returns as percentages", () => {
    expect(pct(0.2991)).toBe("+29.9%")
    expect(pct(-0.05)).toBe("−5.0%")
  })
  it("prefills inputs with plain dollars", () => {
    expect(toInput(-185000)).toBe("1850.00")
    expect(toInput(null)).toBe("")
    expect(toInput(5)).toBe("0.05")
  })
})

describe("demo mode", () => {
  it("remembers the choice and tells the server", () => {
    setDemo(true)
    expect(localStorage.getItem("lumaurel-demo")).toBe("1")
    expect(document.cookie).toContain("lumaurel_demo=1")
    expect(document.documentElement.classList.contains("demo-mode")).toBe(true)
    setDemo(false)
    expect(localStorage.getItem("lumaurel-demo")).toBeNull()
    expect(document.cookie).not.toContain("lumaurel_demo=1")
    expect(document.documentElement.classList.contains("demo-mode")).toBe(false)
    expect(dollars(123456)).toBe("$1,234.56")
  })
})

describe("dates", () => {
  it("steps months across year ends", () => {
    expect(addMonths("2026-12", 1)).toBe("2027-01")
    expect(addMonths("2026-01", -1)).toBe("2025-12")
    expect(addMonths("2026-05", -12)).toBe("2025-05")
  })
  it("prints trip date ranges compactly", () => {
    expect(dateRange("2026-10-29", "2026-11-02")).toBe("Oct 29 – Nov 2, 2026")
    expect(dateRange("2026-10-03", "2026-10-06")).toBe("Oct 3 – 6, 2026")
    expect(dateRange("2026-12-30", "2027-01-02")).toBe("Dec 30, 2026 – Jan 2, 2027")
    expect(dateRange("2026-10-03", "2026-10-03")).toBe("Oct 3, 2026")
    expect(dateRange(null, null)).toBe("No dates")
  })
})

describe("category colors", () => {
  it("shows the saved color, built-in or not", () => {
    expect(categoryColor({ id: 1, key: "housing", name: "Housing", kind: "expense", color: "#ff0000" })).toBe("#ff0000")
    expect(categoryColor({ id: 99, key: null, name: "Pets", kind: "expense", color: "#22aa66" })).toBe("#22aa66")
    expect(categoryColor(undefined)).toBe("#8b8f97")
  })
})

describe("rounded figures", () => {
  it("rounds to the nearest dollar when switched on", () => {
    expect(money(123450)).toBe("$1,234.50")
    setRounded(true)
    expect([money(123450), money(-123449), money(-40)]).toEqual(["$1,235", "-$1,234", "$0"])
    setRounded(false)
  })
})
