/** The 401(k) calculator's math: what to put in from each paycheck to reach the year's limit, and what your employer adds. */

export type Paid = "weekly" | "biweekly" | "semimonthly" | "monthly"
/** They add this percent of what you put in, up to this percent of your pay. */
export type Tier = [rate: number, of: number]

export const CHECKS: Record<Paid, number> = { weekly: 52, biweekly: 26, semimonthly: 24, monthly: 12 }

export interface Job {
  pay_cents: number
  paid: Paid
  /** Paychecks still to come this year. */
  checks: number
  so_far_cents: number
  limit_cents: number
  /** The most yearly pay a match counts. */
  pay_cap_cents: number | null
  /** Null: you don't know. */
  tiers: Tier[] | null
}

/** One way to spread it: the percent of pay for each paycheck left. */
export interface Way {
  rates: number[]
  /** What goes in from each paycheck: the last one stops at the limit. */
  puts: number[]
  put_cents: number
  match_cents: number
  /** What they add to each paycheck. */
  matches: number[]
  /** The paycheck that reaches the limit, from 1; null when none does. */
  full_at: number | null
}

/** Payroll taxes come out first, so about this much of a paycheck is the most that can go in. */
export const MOST = 92
const EPS = 1e-6
const cents = (n: number) => Math.round(n)

const utc = (iso: string) => Date.UTC(Number(iso.slice(0, 4)), Number(iso.slice(5, 7)) - 1, Number(iso.slice(8, 10)))

/** Paychecks after this day in the year (all of them for a later year), counted from the next payday when it's known:
 *  every 2 weeks can be 27 in a year. */
export function checksLeft(paid: Paid, today: string, year: number, next?: string | null): number {
  if (next && /^20\d\d-\d\d-\d\d$/.test(next) && (paid === "weekly" || paid === "biweekly")) {
    const step = (paid === "weekly" ? 7 : 14) * 864e5
    // One that's gone by, or is in the year before, is followed by the same day of the week.
    const from = Math.max(utc(today), Date.UTC(year, 0, 1))
    const first = utc(next) + Math.max(0, Math.ceil((from - utc(next)) / step)) * step
    return Math.max(0, Math.floor((Date.UTC(year, 11, 31) - first) / step) + 1)
  }
  if (next && next > today && Number(next.slice(0, 4)) === year && Number(today.slice(0, 4)) === year) {
    const m = Number(next.slice(5, 7))
    return paid === "monthly" ? 13 - m : (12 - m) * 2 + (Number(next.slice(8, 10)) <= 15 ? 2 : 1)
  }
  if (Number(today.slice(0, 4)) < year) return CHECKS[paid]
  const [m, d] = [Number(today.slice(5, 7)), Number(today.slice(8, 10))]
  const days = Math.round((Date.UTC(year, 11, 31) - Date.UTC(year, m - 1, d)) / 864e5)
  if (paid === "weekly" || paid === "biweekly") return Math.round(days / (paid === "weekly" ? 7 : 14))
  // Paid on the last day of each month, and the 15th too when it's twice.
  const last = new Date(Date.UTC(year, m, 0)).getUTCDate()
  const months = 12 - m + (d < last ? 1 : 0)
  return paid === "monthly" ? months : 12 - m + months + (d < 15 ? 1 : 0)
}

/** Paychecks in the year: a year can have one more than usual. */
const inYear = (j: Pick<Job, "paid" | "checks">) => Math.max(CHECKS[j.paid], j.checks)

/** The month (0 to 11) the nth paycheck left is paid in, counted back from December. */
export const monthOf = (j: Pick<Job, "paid" | "checks">, i: number) => Math.min(11, Math.max(0, Math.ceil(((inYear(j) - j.checks + i + 1) * 12) / inYear(j) - EPS) - 1))

/** Each month's share, a paycheck spread over the days it pays for: months with three paydays would look like a change. */
export function byMonth(j: Pick<Job, "paid" | "checks">, each: number[]): number[] {
  const all = inYear(j)
  const out = Array<number>(12).fill(0)
  each.forEach((cents, i) => {
    const from = ((all - j.checks + i) * 12) / all
    const to = from + 12 / all
    for (let m = Math.floor(from + EPS); m < Math.min(12, to - EPS); m++) out[m] += (cents * (Math.min(m + 1, to) - Math.max(m, from))) / (to - from)
  })
  return out
}

export const checkPay = (j: Job) => j.pay_cents / CHECKS[j.paid]

/** What they add over the paychecks left whatever you put in, also once you've reached the limit. */
export const automatic = (j: Job, percent: number) => cents((((Math.min(j.pay_cents, j.pay_cap_cents ?? Infinity) / CHECKS[j.paid]) * percent) / 100) * j.checks)

/** What they add for one paycheck at this rate. */
function matched(j: Job, rate: number, tiers: Tier[]): number {
  const pay = Math.min(j.pay_cents, j.pay_cap_cents ?? Infinity) / CHECKS[j.paid]
  // A rate is of your whole pay, the match of what counts.
  let left = (rate * checkPay(j)) / pay
  let sum = 0
  for (const [add, of] of tiers) {
    const part = Math.min(left, of)
    sum += (((pay * part) / 100) * add) / 100
    left -= part
  }
  return sum
}

export function simulate(j: Job, rates: number[], tiers = j.tiers ?? []): Way {
  const pay = checkPay(j)
  let total = j.so_far_cents
  const matches: number[] = []
  let full_at: number | null = total >= j.limit_cents ? 0 : null
  const puts = rates.map((rate, i) => {
    const put = Math.max(0, Math.min((pay * rate) / 100, j.limit_cents - total))
    total += put
    matches.push(matched(j, (put / pay) * 100, tiers))
    if (full_at == null && total > j.limit_cents - 0.5) full_at = i + 1
    return put
  })
  return { rates, puts, put_cents: cents(total - j.so_far_cents), match_cents: cents(matches.reduce((a, b) => a + b, 0)), matches, full_at }
}

/** Whole percents that reach it with the last paycheck: one, then one more for the last few. */
function steps(left: number, checks: number, pay: number): number[] {
  const low = Math.floor((left / (checks * pay)) * 100 + EPS)
  const more = Math.min(checks, Math.max(0, Math.ceil((left - (low / 100) * pay * checks) / (pay / 100) - EPS)))
  return Array.from({ length: checks }, (_, i) => (i < checks - more ? low : low + 1))
}

export interface Plan {
  left_cents: number
  /** The percent that lands on it exactly. */
  exact: number
  per_check_cents: number
  per_month_cents: number
  /** The most they'd add over the paychecks left, as far as the limit lets you put in; a full match takes `need` percent of your pay. */
  match_cents: number
  need: number
  /** Null when it takes more than your pay can give. */
  even: Way | null
}

export function plan(j: Job): Plan {
  const pay = checkPay(j)
  const left = Math.max(0, j.limit_cents - j.so_far_cents)
  const exact = j.checks && pay ? (left / (j.checks * pay)) * 100 : 0
  const tiers = j.tiers ?? []
  const need = tiers.reduce((s, [, of]) => s + of, 0)
  const base = { left_cents: left, exact, per_check_cents: j.checks ? left / j.checks : 0, per_month_cents: j.checks ? Math.min(left, ((left / j.checks) * CHECKS[j.paid]) / 12) : 0, match_cents: cents(j.checks * matched(j, Math.min(need, exact), tiers)), need }
  if (!j.checks || !pay || exact > MOST + EPS) return { ...base, even: null }
  return { ...base, even: spread(j, [], j.checks) }
}

/** After these, evenly over the paychecks left. Rounded up to one percent, it's reached early and the last ones can miss some
 *  match: past $100 of it, the percent goes up partway instead. Not knowing the match, a common one stands in. */
function spread(j: Job, before: number[], checks: number): Way {
  const pay = checkPay(j)
  const left = j.limit_cents - j.so_far_cents - before.reduce((s, r) => s + (r * pay) / 100, 0)
  const flat = [...before, ...Array<number>(checks).fill(Math.ceil((left / (checks * pay)) * 100 - EPS))]
  const stepped = [...before, ...steps(left, checks, pay)]
  const test: Tier[] = j.tiers ?? [[100, 6]]
  return simulate(j, simulate(j, stepped, test).match_cents - simulate(j, flat, test).match_cents >= 10_000 ? stepped : flat)
}

/** What a plan's true-up would add after the year: the match on the same money put in evenly, less what came with it. */
export const madeUp = (j: Job, w: Way) => Math.max(0, simulate(j, Array<number>(j.checks).fill((w.put_cents / (j.checks * checkPay(j))) * 100)).match_cents - w.match_cents)

/** What it earns by the end of the year at this yearly return. */
export const growth = (j: Job, w: Way, yearly: number) => cents(w.puts.reduce((s, put, i) => s + put * ((1 + yearly) ** ((w.puts.length - i - 1) / CHECKS[j.paid]) - 1), 0))

/** As much as `rate` percent of each paycheck until the limit. */
export const front = (j: Job, rate: number) => simulate(j, Array<number>(j.checks).fill(rate))

/** The same, holding back enough that every later paycheck still gets the full match. Null when there's no room for it. */
export function frontKept(j: Job, rate: number): Way | null {
  const pay = checkPay(j)
  const need = Math.ceil(plan(j).need)
  if (!need || rate <= need) return null
  const left = j.limit_cents - j.so_far_cents
  const early = Math.floor((left - (need / 100) * pay * j.checks) / (((rate - need) / 100) * pay) + EPS)
  if (early < 1 || early >= j.checks) return null
  return spread(j, Array<number>(early).fill(rate), j.checks - early)
}

/** [[23, 21], [24, 5]]: each percent and for how many paychecks in a row. */
export function runs(rates: number[]): [rate: number, checks: number][] {
  const out: [number, number][] = []
  for (const r of rates) {
    if (out.length && out[out.length - 1][0] === r) out[out.length - 1][1]++
    else out.push([r, 1])
  }
  return out
}
