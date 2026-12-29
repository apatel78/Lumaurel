import type { Category } from "./api"

const whole = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", maximumFractionDigits: 0 })
const exact = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", minimumFractionDigits: 2 })

// "Rounded figures" in Settings: every amount to the nearest dollar.
const ROUND_KEY = "lumaurel-round"
let rounded = typeof localStorage !== "undefined" && localStorage.getItem(ROUND_KEY) === "1"
export const isRounded = () => rounded
export function setRounded(on: boolean) {
  rounded = on
  if (on) localStorage.setItem(ROUND_KEY, "1")
  else localStorage.removeItem(ROUND_KEY)
  // The server-drawn pages read this cookie.
  document.cookie = `lumaurel_round=${on ? "1" : "0"}; path=/; max-age=${on ? 31536000 : 0}; SameSite=Lax${location.protocol === "https:" ? "; Secure" : ""}`
}

// Demo mode: the server answers from a separate set of made-up data (src/demo.rs).
export const DEMO_KEY = "lumaurel-demo"
// The screen reads storage and the server reads the cookie. If either says demo, it's demo:
// showing the banner over real data (or editing it) is the mistake that must not happen.
let demo =
  typeof localStorage !== "undefined" && (localStorage.getItem(DEMO_KEY) === "1" || /(^|; )lumaurel_demo=1/.test(document.cookie))
export const isDemo = () => demo
export function setDemo(on: boolean) {
  demo = on
  if (on) localStorage.setItem(DEMO_KEY, "1")
  else localStorage.removeItem(DEMO_KEY)
  // The server reads this cookie to decide which data to answer with.
  document.cookie = `lumaurel_demo=${on ? "1" : "0"}; path=/; max-age=${on ? 31536000 : 0}; SameSite=Lax${location.protocol === "https:" ? "; Secure" : ""}`
  document.documentElement.classList.toggle("demo-mode", on)
}
if (typeof document !== "undefined") {
  if (demo) setDemo(true)
  // Switched in another tab: start over so this one doesn't keep showing the other data.
  window.addEventListener("storage", (e) => e.key === DEMO_KEY && location.reload())
}
/** Names the browser tab after the page. */
export const nameTab = (page: string) => {
  document.title = `${isDemo() ? "DEMO · " : ""}${page} · Lumaurel`
}
/** $1,234.56, or $1,234 when there are no cents (or figures are rounded). */
export const money = (cents: number) => {
  // Halves round away from zero, and there's never a "-$0".
  const c = rounded ? Math.sign(cents) * Math.round(Math.abs(cents) / 100) * 100 || 0 : cents || 0
  return (c % 100 === 0 ? whole : exact).format(c / 100)
}
/** +$1,234.56 / −$1,234.56 (true minus sign), and plain $0 */
export const signed = (cents: number) => (money(cents) === "$0" ? "" : cents < 0 ? "−" : "+") + money(Math.abs(cents))
/** "last seen" -> "Last seen": text after a dot starts with a capital. */
export const cap = (s: string) => s.charAt(0).toUpperCase() + s.slice(1)
/** $117.9K */
export const compact = (cents: number) => {
  const v = cents / 100
  if (Math.abs(v) >= 1_000_000) return `$${(v / 1_000_000).toFixed(2)}M`
  if (Math.abs(v) >= 1000) return `$${(v / 1000).toFixed(1)}K`
  return `$${Math.round(v)}`
}
/** Axis labels, all with the same number of decimals and enough of them to tell the lines apart: 1.5K 2.0K, or 1,102 1,104. */
export const tickLabels = (ticks: number[]) => {
  const top = Math.max(...ticks.map(Math.abs)) / 100
  const [unit, suffix] = top >= 1_000_000 ? [1_000_000, "M"] : top >= 1000 ? [1000, "K"] : [1, ""]
  const decimals = (u: number) => [0, 1, 2, 3, 4].find((n) => ticks.every((t) => Math.abs((t / 100 / u) * 10 ** n - Math.round((t / 100 / u) * 10 ** n)) < 1e-6)) ?? 4
  const text = (n: number, u: number, s: string) => ticks.map((t) => (t / 100 / u).toLocaleString("en-US", { minimumFractionDigits: n, maximumFractionDigits: n }) + s)
  // Past two decimals of a thousand, whole dollars are easier to read.
  return unit === 1000 && decimals(unit) > 2 ? text(Math.min(2, decimals(1)), 1, "") : text(unit === 1 ? Math.min(2, decimals(1)) : decimals(unit), unit, suffix)
}
export const pct = (r: number) => {
  const n = Math.abs(r * 100).toFixed(1)
  return n === "0.0" ? "0.0%" : `${r > 0 ? "+" : "−"}${n}%`
}
export const shares = (n: number) => n.toLocaleString("en-US", { maximumFractionDigits: 4 })
/** Dollars for an <input>: 1234.5 → "1234.50". */
export const toInput = (cents: number | null | undefined) => (cents == null ? "" : (Math.abs(cents) / 100).toFixed(2))

export const parseDate = (iso: string) => {
  const [y, m, d] = iso.split("-").map(Number)
  return new Date(y, m - 1, d)
}
/** A transaction's date as it is: "Dec 2", with the year when it isn't this year. No "Today" or weekdays. */
export const txnDate = (iso: string) => {
  const d = parseDate(iso)
  return d.toLocaleDateString("en-US", { month: "short", day: "numeric", ...(d.getFullYear() === new Date().getFullYear() ? {} : { year: "numeric" }) })
}
/** The one way dates read everywhere: "Today", "Yesterday", the weekday for 2–6 days ago, "Nov 21" earlier this year, "Jul 20, 2025" from another year. */
export const shortDate = (iso: string) => {
  const d = parseDate(iso)
  const now = new Date()
  const days = Math.round((+new Date(now.getFullYear(), now.getMonth(), now.getDate()) - +d) / 864e5)
  if (days === 0) return "Today"
  if (days === 1) return "Yesterday"
  if (days === -1) return "Tomorrow"
  if (Math.abs(days) >= 2 && Math.abs(days) <= 6) return d.toLocaleDateString("en-US", { weekday: "long" })
  return d.toLocaleDateString("en-US", { month: "short", day: "numeric", ...(d.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }) })
}
/** A date after other words: "Updated yesterday", "Synced today, 3:00 AM". */
export const within = (label: string) => label.replace(/^(Today|Yesterday|Tomorrow)/, (d) => d.toLowerCase())
export const monthKey = (iso: string) => iso.slice(0, 7)
/** "December", or "December 2024" once it's a year or more back. */
export const monthTitle = (key: string, todayKey: string) => {
  const [y, m] = key.split("-").map(Number)
  const [ty, tm] = todayKey.split("-").map(Number)
  const name = new Date(y, m - 1, 1).toLocaleDateString("en-US", { month: "long" })
  return (ty - y) * 12 + (tm - m) >= 12 ? `${name} ${y}` : name
}
export const addMonths = (key: string, n: number) => {
  const [y, m] = key.split("-").map(Number)
  const d = new Date(y, m - 1 + n, 1)
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}`
}

/** A category's saved color (built-in ones were given the app palette by migration 0007). */
export const categoryColor = (c: Category | Pick<Category, "key" | "color"> | undefined) => (c ? c.color : "#8b8f97")

const TYPE_LABEL: Record<string, string> = {
  mutual_fund: "Mutual funds",
  etf: "ETFs",
  stock: "Stocks",
  equity: "Stocks",
  crypto: "Crypto",
  cryptocurrency: "Crypto",
  bond: "Bonds",
  fixed_income: "Bonds",
  cash: "Cash",
  option: "Options",
}
export const securityTypeLabel = (t: string) => TYPE_LABEL[t] ?? t.replace(/_/g, " ").replace(/^./, (c) => c.toUpperCase())
/** One holding's type, in the singular ("Stock", "ETF"); the plural labels above are for groups. */
const TYPE_ONE: Record<string, string> = {
  mutual_fund: "Mutual fund",
  etf: "ETF",
  stock: "Stock",
  equity: "Stock",
  crypto: "Crypto",
  cryptocurrency: "Crypto",
  bond: "Bond",
  fixed_income: "Bond",
  cash: "Cash",
  option: "Option",
}
export const securityTypeOne = (t: string) => TYPE_ONE[t] ?? t.replace(/_/g, " ").replace(/^./, (c) => c.toUpperCase())
// One colour per holding type, the same everywhere in the app.
const TYPE_COLOR: Record<string, string> = { equity: "#338ced", stock: "#338ced", etf: "#00a888", mutual_fund: "#9887ef", fixed_income: "#d28e05", bond: "#d28e05", cash: "#0aac23", cryptocurrency: "#e76624", crypto: "#e76624", option: "#e24d8b", derivative: "#e24d8b" }
export const typeColor = (t: string) => TYPE_COLOR[t] ?? "#8a8f98"

export const CADENCE_LABEL: Record<string, string> = {
  weekly: "Weekly",
  biweekly: "Every 2 weeks",
  semimonthly: "Twice a month",
  monthly: "Monthly",
  quarterly: "Every 3 months",
  yearly: "Yearly",
}
export const dateRange = (a: string | null, b: string | null) => {
  if (!a) return "No dates"
  if (!b || a === b) return parseDate(a).toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" })
  const [x, y] = [parseDate(a), parseDate(b)]
  const sameYear = x.getFullYear() === y.getFullYear()
  const left = x.toLocaleDateString("en-US", { month: "short", day: "numeric", ...(sameYear ? {} : { year: "numeric" }) })
  const sameMonth = sameYear && x.getMonth() === y.getMonth()
  const right = sameMonth ? `${y.getDate()}, ${y.getFullYear()}` : y.toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" })
  return `${left} – ${right}`
}

/** Part of a whole as "7.93%". Something too small to show is "<0.01%", never zero; the same just short of all of it. */
export function shareOf(part: number, whole: number) {
  const p = whole > 0 ? (part / whole) * 100 : 0
  if (p > 0 && p < 0.01) return "<0.01%"
  if (p > 99.99 && p < 100) return ">99.99%"
  return `${p.toFixed(2)}%`
}

/** Percentages to one decimal that add up to exactly 100: the leftover tenths go to the largest remainders. */
export function percents(shares: number[]) {
  const tenths = shares.map((s) => Math.floor(s * 1000))
  const short = Math.round(shares.reduce((a, b) => a + b, 0) * 1000) - tenths.reduce((a, b) => a + b, 0)
  shares
    .map((s, i) => [s * 1000 - tenths[i], i] as const)
    .sort((a, b) => b[0] - a[0])
    .slice(0, Math.max(0, short))
    .forEach(([, i]) => tenths[i]++)
  return tenths.map((t) => t / 10)
}

/** Money paid back to a card: it moves money you already spent, so it belongs under Transfers. */
export const looksLikeCardPayment = (description: string) =>
  /payment\W*thank you|(credit card|card|crd)\b.*(payment|autopay|epay)|autopay payment|\be-?payment\b/i.test(description)

/** Months to pay off a loan and the interest still to come, or null if the payment never gets there. */
export function payoff(balanceCents: number, rateBps: number, paymentCents: number) {
  if (balanceCents <= 0 || paymentCents <= 0) return null
  const r = rateBps / 10000 / 12
  if (paymentCents <= balanceCents * r) return null
  let left = balanceCents
  let interest = 0
  let months = 0
  while (left > 0 && months < 1200) {
    const i = Math.round(left * r)
    interest += i
    left += i - paymentCents
    months++
  }
  return left > 0 ? null : { months, interest_cents: interest }
}

/** What holdings cost, and what they've gained, counting only those whose cost is known. */
export function costBasis(holdings: { value_cents: number; cost_basis_cents: number | null; type: string }[]) {
  const invested = holdings.filter((h) => h.type !== "cash")
  const known = invested.filter((h) => h.cost_basis_cents != null)
  if (!known.length) return null
  const cost = known.reduce((s, h) => s + h.cost_basis_cents!, 0)
  return { cost_cents: cost, gain_cents: known.reduce((s, h) => s + h.value_cents, 0) - cost, missing: invested.length - known.length }
}

/** Dollars in another currency at your own rate. */
export const inCurrency = (cents: number, currency: string, perDollar: number) =>
  new Intl.NumberFormat("en-US", { style: "currency", currency }).format((cents / 100) * perDollar)

/** The fields that differ from what's saved. Sending only these can't undo a change made in another tab. */
export function changed<T extends object>(now: T, saved: T): Partial<T> {
  return Object.fromEntries(Object.entries(now).filter(([k, v]) => v !== saved[k as keyof T])) as Partial<T>
}

/** How much something grew, as a share of what it was. Null when there's nothing to compare with, or the jump is too big to mean much. */
export const growth = (now: number, then: number) => (then > 0 && Math.abs(now - then) <= 10 * then ? (now - then) / then : null)
