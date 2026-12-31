import { expect, it } from "vitest"
import { automatic, byMonth, checksLeft, front, frontKept, growth, madeUp, monthOf, plan, runs, type Job } from "../k401"

const job = (pay: number, more: Partial<Job> = {}): Job => ({ pay_cents: pay * 100, paid: "biweekly", checks: 26, so_far_cents: 0, limit_cents: 2_550_000, pay_cap_cents: 37_500_000, tiers: [[50, 6]], ...more })

it("spreads the limit over the year, in whole percents that keep the match", () => {
  const j = job(110_000)
  const p = plan(j)
  expect([p.exact.toFixed(2), Math.round(p.per_check_cents), Math.round(p.per_month_cents), p.match_cents]).toEqual(["23.18", 98_077, 212_500, 330_000])
  // One percent all year, for $69 of match.
  expect(runs(p.even!.rates)).toEqual([[24, 26]])
  expect([p.even!.put_cents, p.even!.match_cents]).toEqual([2_550_000, 323_077])
  // Without a match to lose it's one percent, reached a little early.
  expect(runs(plan(job(110_000, { tiers: [] })).even!.rates)).toEqual([[24, 26]])
  const high = plan(job(300_000, { paid: "semimonthly", checks: 24, limit_cents: 3_725_000, tiers: [[100, 3], [50, 2]] }))
  expect([high.match_cents, runs(high.even!.rates)]).toEqual([1_200_000, [[12, 14], [13, 10]]])
})

it("shows what front-loading costs, and how to keep the match", () => {
  const j = job(110_000)
  const f = front(j, 50)
  expect([f.full_at, f.match_cents, f.put_cents]).toEqual([13, 158_077, 2_550_000])
  const k = frontKept(j, 50)!
  expect([runs(k.rates), k.match_cents, k.put_cents]).toEqual([[[50, 10], [6, 9], [7, 7]], 330_000, 2_550_000])
  expect(frontKept(job(110_000, { tiers: [] }), 50)).toBeNull()
  const high = job(300_000, { paid: "semimonthly", checks: 24, limit_cents: 3_725_000, tiers: [[100, 3], [50, 2]] })
  expect([front(high, 50).full_at, front(high, 50).match_cents]).toEqual([6, 300_000])
})

it("plans what's left of the year with what's already in", () => {
  const j = job(90_000, { checks: 13, so_far_cents: 900_000, limit_cents: 2_450_000, pay_cap_cents: 36_000_000, tiers: [[100, 4]] })
  const p = plan(j)
  expect([p.exact.toFixed(2), Math.round(p.per_check_cents), Math.round(p.per_month_cents)]).toEqual(["34.44", 119_231, 258_333])
  expect([front(j, 50).full_at, front(j, 50).match_cents]).toEqual([9, 124_615])
  expect(plan(job(48_000, { checks: 5 })).even).toBeNull()
  expect(plan(job(48_000, { so_far_cents: 2_600_000 })).left_cents).toBe(0)
  expect(plan(job(48_000, { checks: 0 })).even).toBeNull()
})

it("counts the paychecks left", () => {
  expect(checksLeft("biweekly", "2026-12-31", 2027)).toBe(26)
  expect(checksLeft("biweekly", "2026-07-01", 2026)).toBe(13)
  expect(checksLeft("monthly", "2026-12-31", 2026)).toBe(0)
  expect(checksLeft("monthly", "2026-12-30", 2026)).toBe(1)
  expect(checksLeft("semimonthly", "2026-12-01", 2026)).toBe(2)
  expect(checksLeft("semimonthly", "2026-12-15", 2026)).toBe(1)
  expect(checksLeft("semimonthly", "2027-01-01", 2027)).toBe(24)
  expect(checksLeft("weekly", "2026-12-24", 2026)).toBe(1)
})

it("never calls match lost that the limit wouldn't have let you get", () => {
  const j = job(200_000, { tiers: [[50, 100]] })
  expect([plan(j).match_cents, plan(j).even!.match_cents, front(j, 50).match_cents]).toEqual([1_275_000, 1_275_000, 1_275_000])
  expect(plan(job(300_000, { tiers: [[100, 10]] })).match_cents).toBe(2_550_000)
  // Most paydays every two weeks still have one after December 18.
  expect([checksLeft("biweekly", "2026-12-18", 2026), checksLeft("biweekly", "2026-11-06", 2026)]).toEqual([1, 4])
})

it("counts real paydays from the next one", () => {
  // Fridays from January 1, 2027: 27 of them.
  expect(checksLeft("biweekly", "2026-12-31", 2027, "2027-01-01")).toBe(27)
  expect(checksLeft("biweekly", "2026-12-31", 2027, "2027-01-08")).toBe(26)
  expect(checksLeft("weekly", "2026-12-31", 2027, "2027-01-01")).toBe(53)
  expect(checksLeft("biweekly", "2026-12-18", 2026, "2026-12-24")).toBe(1)
  expect(checksLeft("biweekly", "2026-12-18", 2026, "2027-01-07")).toBe(0)
  // One that's gone by still says which weeks.
  expect(checksLeft("biweekly", "2027-03-01", 2027, "2027-01-01")).toBe(22)
  expect(checksLeft("semimonthly", "2026-12-10", 2026, "2026-12-31")).toBe(1)
  expect(checksLeft("monthly", "2026-11-05", 2026, "2026-11-28")).toBe(2)
  const j = job(110_000, { checks: 27 })
  expect(byMonth(j, plan(j).even!.puts).reduce((a, b) => a + b, 0)).toBeCloseTo(2_550_000)
})

it("shows what a true-up brings back, and what sooner earns", () => {
  const j = job(130_000)
  expect(madeUp(j, front(j, 50))).toBeGreaterThan(220_000)
  // Putting in too little for the match isn't made up.
  expect(Math.round(madeUp(j, front(j, 3)))).toBe(0)
  expect(growth(j, front(j, 50), 0.07) - growth(j, plan(j).even!, 0.07)).toBeGreaterThan(48_000)
})

it("puts paychecks in their months", () => {
  expect([0, 1, 2].map((i) => monthOf({ paid: "semimonthly", checks: 3 }, i))).toEqual([10, 11, 11])
  const all = byMonth({ paid: "biweekly", checks: 26 }, Array(26).fill(1200))
  expect(all.map(Math.round)).toEqual(Array(12).fill(2600))
  expect(byMonth({ paid: "monthly", checks: 2 }, [5, 7])).toEqual([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 7])
})

it("adds the automatic part up to the pay that counts, for the paychecks left", () => {
  expect([automatic(job(100_000), 4), automatic(job(100_000, { checks: 13 }), 4), automatic(job(500_000), 4)]).toEqual([400_000, 200_000, 1_500_000])
})
