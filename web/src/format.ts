import type { Category } from "./api"

const whole = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", maximumFractionDigits: 0 })
const exact = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", minimumFractionDigits: 2 })

// Demo mode: every dollar amount and percentage prints as dots, so you can show
// the app to someone without showing your money. Shared with the server pages
// (static/app.js) through localStorage.
export const DEMO_KEY = "lumaurel-demo"
let demo = typeof localStorage !== "undefined" && localStorage.getItem(DEMO_KEY) === "1"
export const isDemo = () => demo
export function setDemo(on: boolean) {
  demo = on
  if (on) localStorage.setItem(DEMO_KEY, "1")
  else localStorage.removeItem(DEMO_KEY)
  // The server pages read this cookie so they render with amounts hidden.
  document.cookie = `lumaurel_demo=${on ? "1" : "0"}; path=/; max-age=${on ? 31536000 : 0}; SameSite=Lax${location.protocol === "https:" ? "; Secure" : ""}`
  document.documentElement.classList.toggle("demo-mode", on)
}
if (typeof document !== "undefined") document.documentElement.classList.toggle("demo-mode", demo)
const DOTS = "••••"

/** $1,234 */
export const dollars = (cents: number) => (demo ? `$${DOTS}` : whole.format(Math.round(cents / 100)))
/** $1,234.56 */
export const money = (cents: number) => (demo ? `$${DOTS}.••` : exact.format(cents / 100))
/** +$1,234.56 / −$1,234.56 (true minus sign) */
export const signed = (cents: number, fmt = money) => (cents < 0 ? "−" : "+") + fmt(Math.abs(cents))
/** $117.9K */
export const compact = (cents: number) => {
  if (demo) return "$••"
  const v = cents / 100
  if (Math.abs(v) >= 1_000_000) return `$${(v / 1_000_000).toFixed(2)}M`
  if (Math.abs(v) >= 1000) return `$${(v / 1000).toFixed(1)}K`
  return `$${Math.round(v)}`
}
export const pct = (r: number) => (demo ? "••%" : `${r >= 0 ? "+" : "−"}${Math.abs(r * 100).toFixed(1)}%`)
/** Dollars for an <input>: 1234.5 → "1234.50". */
export const toInput = (cents: number | null | undefined) => (cents == null ? "" : (Math.abs(cents) / 100).toFixed(2))

export const parseDate = (iso: string) => {
  const [y, m, d] = iso.split("-").map(Number)
  return new Date(y, m - 1, d)
}
export const shortDate = (iso: string) => parseDate(iso).toLocaleDateString("en-US", { month: "short", day: "numeric" })
export const monthKey = (iso: string) => iso.slice(0, 7)
export const addMonths = (key: string, n: number) => {
  const [y, m] = key.split("-").map(Number)
  const d = new Date(y, m - 1 + n, 1)
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}`
}

// Dark-mode category colors (checked for color-blind separation). The database keeps
// the original light-mode colors; known keys map onto this palette, the rest keep theirs.
const DARK: Record<string, string> = {
  housing: "#338ced",
  shopping: "#e76624",
  groceries: "#00a888",
  dining: "#d28e05",
  gas: "#e24d8b",
  transportation: "#e24d8b",
  subscriptions: "#0aac23",
  health: "#9887ef",
  utilities: "#eb6263",
  travel: "#16b8d6",
  entertainment: "#c07be8",
  other: "#8b8f97",
  paycheck: "#8b8f97",
  interest: "#8b8f97",
  dividends: "#8b8f97",
  other_income: "#8b8f97",
  transfer: "#6b6f78",
}
export const categoryColor = (c: Category | undefined) => (c ? (c.key && DARK[c.key]) || c.color : "#8b8f97")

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
export const ALLOCATION_COLORS = ["#00a888", "#d28e05", "#e24d8b", "#0aac23", "#9887ef", "#338ced", "#e76624"]

export const CADENCE_LABEL: Record<string, string> = {
  weekly: "Weekly",
  biweekly: "Every 2 weeks",
  semimonthly: "Twice a month",
  monthly: "Monthly",
  quarterly: "Every 3 months",
  yearly: "Yearly",
}
export const longDate = (iso: string) => parseDate(iso).toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" })
export const dateRange = (a: string | null, b: string | null) => {
  if (!a) return "No dates"
  if (!b || a === b) return longDate(a)
  const [x, y] = [parseDate(a), parseDate(b)]
  const sameYear = x.getFullYear() === y.getFullYear()
  const left = x.toLocaleDateString("en-US", { month: "short", day: "numeric", ...(sameYear ? {} : { year: "numeric" }) })
  const sameMonth = sameYear && x.getMonth() === y.getMonth()
  const right = sameMonth ? `${y.getDate()}, ${y.getFullYear()}` : y.toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" })
  return `${left} – ${right}`
}
