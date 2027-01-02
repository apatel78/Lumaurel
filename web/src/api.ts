// Types for the Rust JSON endpoints in src/web/api_v1.rs.

export type Cents = number

export interface Account {
  id: string
  name: string
  institution: string | null
  group: "cash" | "credit" | "investments" | "hsa" | "loans" | "other"
  group_label: string
  type_label: string
  balance_cents: Cents | null
  stale: boolean
  is_manual?: boolean
  /** A bank source still brings it. */
  connected?: boolean
}

export interface Category {
  id: number
  key: string | null
  name: string
  kind: "expense" | "income" | "transfer"
  color: string
  /** An emoji shown in place of the color dot. */
  icon: string | null
  /** Still names past transactions, but can't be picked for new ones. */
  archived?: boolean
  /** The categories it's under. Its money counts in full in each. */
  parent_ids?: number[]
}

export interface Txn {
  id: string
  date: string
  title: string
  /** Exactly as the bank sent it. */
  description: string
  /** The same in readable capitals, for lists. */
  text: string
  account: string
  institution?: string
  account_type?: string
  amount_cents: Cents
  pending: boolean
  kind: string
  category_id: number | null
  /** Other categories you filed it under too; its money counts only in category_id. */
  also_category_ids?: number[]
  /** The rule that files this merchant under this category, if there is one. */
  /** The merchant's rule, if it files exactly like this one: the same main category and the same others. */
  merchant_rule?: number | null
  /** Where the merchant's rule files it, whatever this one's category is. */
  merchant_rule_category?: number | null
  needs_review: boolean
  split_count: number
  /** The cleaned-up merchant name; "rename every one" applies to all of these. */
  merchant: string
  display_name: string | null
  alias: string | null
  trip_id: number | null
  trip_name: string | null
  /** You typed it in yourself, so it can be changed or deleted. */
  by_hand?: boolean
  category_locked: boolean
  note: string | null
}

export interface CategorySpend {
  category_id: number | null
  /** With the categories under it. One under two parents is in both, so these can add up to more than the total. */
  spent_cents: Cents
  count: number
  /** Filed under this very category. */
  own_cents?: Cents
  own_count?: number
  /** What counts toward its limit, which nothing is left out of. */
  limit_spent_cents?: Cents
  limit_cents: Cents | null
}

export interface Holding {
  symbol: string | null
  name: string
  type: string
  value_cents: Cents
  cost_basis_cents: Cents | null
  accounts: string[]
}

export interface Investments {
  period: string
  value_cents: Cents
  gain_cents: Cents
  return_rate: number | null
  allocation: { type: string; value_cents: Cents }[]
  holdings: Holding[]
  accounts: { id: string; name: string; balance_cents: Cents | null; gain_cents: Cents | null }[]
}

export interface Upcoming {
  name: string
  date: string
  amount_cents: Cents
  category_id: number | null
  /** false: guessed from history, not yet confirmed on the Recurring page. */
  confirmed: boolean
}

export interface Overview {
  today: string
  month: {
    start: string
    label: string
    current: boolean
    as_of: string
    days_in_month: number
    day: number
    income_cents: Cents
    spent_cents: Cents
    budget_cents?: Cents | null
    by_category: CategorySpend[]
    /** Every limit this month, by category, spent on or not. */
    limits?: Record<string, Cents>
  }
  /** The categories you picked for this page (null is uncategorized). None: the biggest are shown. */
  featured?: (number | null)[]
  totals: { net_worth_cents: Cents; cash_cents: Cents; invested_cents: Cents; debt_cents: Cents }
  accounts: Account[]
  categories: Category[]
  net_worth: [string, Cents][]
  /** The first day all of it rests on records; before it, investments are held at their first known value. */
  net_worth_since?: string
  investments: Investments | null
  upcoming: Upcoming[]
  recent: Txn[]
  uncategorized: number
  last_sync_label: string
  /** A sync or history download is going right now (from any tab, device or the daily job). */
  sync_running?: boolean
  /** Banks that need you: sign in again, a new setup token. */
  attention?: string[]
  /** All of `attention` is about services that didn't answer, and they're asked again without you. False once it has gone on for days. */
  retrying?: boolean
  /** These are the made-up accounts from `lumaurel demo-data`. */
  sample?: boolean
}

/** What the sidebar shows (GET /api/v1/sidebar; also a subset of Overview). */
export type SidebarData = Pick<Overview, "accounts" | "uncategorized" | "last_sync_label" | "retrying" | "sync_running" | "attention" | "sample">

/**
 * The last data loaded in this browser tab, so a page can draw at once and refresh after.
 * sessionStorage: gone when the tab closes, and cleared on sign-out.
 */
export const tabCache = {
  get<T>(key: string): T | null {
    try {
      const v = sessionStorage.getItem(`lumaurel:${key}`)
      return v ? (JSON.parse(v) as T) : null
    } catch {
      return null
    }
  },
  set(key: string, value: unknown) {
    try {
      sessionStorage.setItem(`lumaurel:${key}`, JSON.stringify(value))
    } catch {
      // Full or unavailable: just don't cache.
    }
  },
  clear() {
    try {
      sessionStorage.clear()
    } catch {
      // Unavailable.
    }
  },
}

/** One merchant's transactions that still need a category. */
export interface ReviewGroup {
  payee: string
  name: string
  count: number
  total_cents: Cents
  first_date: string
  last_date: string
  /** A recurring item these look like. Only offered, never applied by itself. */
  suggestion: { category_id: number; from: string } | null
  /** Ignored for good: its new transactions aren't asked about either. */
  new_ones_too?: boolean
  rows: Txn[]
}

/** A stay away from home found in the transactions, offered as a trip. */
export interface TripSuggestion {
  key: string
  places: string[]
  start_date: string
  end_date: string
  total_cents: Cents
  ids: string[]
}

export interface TxnPage {
  rows: Txn[]
  more: boolean
  count: number
  inflow_cents: Cents
  outflow_cents: Cents
  /** Listed under the picked category, but counted in their main one. */
  elsewhere?: number
}

/** One line of what a credit card gives back. */
export interface CardRate {
  /** Percent back, or points per dollar. */
  rate: number
  /** They count for the categories under them too. */
  category_ids: number[]
  /** Only there ("Amazon"), so not the category's usual rate. Empty: anywhere. */
  at: string
  limit: string
  from: string | null
  until: string | null
}

export interface RewardCard {
  id: string
  name: string
  /** A card the app knows. */
  preset: string | null
  point_cents: number
  base: number
  /** null until you say. */
  rates: CardRate[] | null
}

export interface CardPreset {
  key: string
  name: string
  issuer: string
  points: boolean
  base: number
  rates: CardRate[]
}

export interface CardsPage {
  today: string
  cards: RewardCard[]
  presets: CardPreset[]
}

export type SavedRewards = { preset: string; point_cents: number } | { preset: null; point_cents: number; base: number; rates: CardRate[] }

/** POST a JSON body (the passkey and settings endpoints speak JSON, not forms). */
async function json<T>(path: string, body: unknown): Promise<T> {
  const res = await ask(path, {
    method: "POST",
    headers: { Accept: "application/json", "Content-Type": "application/json" },
    credentials: "same-origin",
    body: JSON.stringify(body),
  })
  const out = await res.json().catch(() => ({}))
  if (!res.ok) throw new Error(out.error ?? `${res.status} ${res.statusText}`)
  return out as T
}

/** fetch, saying what went wrong in words when there's no answer at all. */
async function ask(path: string, init: RequestInit): Promise<Response> {
  try {
    return await fetch(path, init)
  } catch {
    throw new Error(navigator.onLine === false ? "You're offline" : "The app didn't answer. Check your connection")
  }
}

async function get<T>(path: string): Promise<T> {
  const res = await ask(path, { headers: { Accept: "application/json" }, credentials: "same-origin" })
  if (res.status === 401) {
    window.location.href = "/login"
    throw new Error("Signed out")
  }
  if (!res.ok) throw new Error(`${res.status} ${res.statusText}`)
  return res.json() as Promise<T>
}

// A double-click sends the same thing twice before the first answers; send it once.
const sending = new Map<string, Promise<unknown>>()

function post<T>(path: string, form: [string, string][], keepalive = false): Promise<T> {
  const key = `${path}?${new URLSearchParams(form)}`
  let p = sending.get(key) as Promise<T> | undefined
  if (!p) {
    p = send<T>(path, form, keepalive).finally(() => sending.delete(key))
    sending.set(key, p)
  }
  return p
}

async function send<T>(path: string, form: [string, string][], keepalive = false): Promise<T> {
  const res = await ask(path, {
    method: "POST",
    headers: { Accept: "application/json", "Content-Type": "application/x-www-form-urlencoded" },
    credentials: "same-origin",
    body: new URLSearchParams(form),
    // Outlives the page: a reload or a closed tab doesn't hang up on the server mid-request.
    ...(keepalive ? { keepalive: true } : {}),
  })
  const body = await res.json().catch(() => ({}))
  if (!res.ok) throw new Error(body.error ?? `${res.status} ${res.statusText}`)
  return body as T
}

export interface Trip {
  id: number
  name: string
  start_date: string | null
  end_date: string | null
  note: string | null
  count: number
  total_cents: Cents
  first_date: string | null
  last_date: string | null
  by_category: { category_id: number | null; spent_cents: Cents }[]
}

export interface RuleChange {
  date: string
  title: string
  amount_cents: Cents
  category: string | null
  /** The other categories it would be in. */
  also?: string[]
}

/** Left out: not changed (when saving an existing trip). */
export type TripInput = {
  name?: string
  start_date?: string
  end_date?: string
  note?: string
  budget?: string
  currency?: string
  fx_rate?: string
}

export interface TripDetail {
  trip: { id: number; name: string; start_date: string | null; end_date: string | null; note: string | null; total_cents: Cents; count: number; budget_cents?: Cents | null; currency?: string | null; fx_rate?: number | null }
  /** What it cost by category, refunds taken off; adds up to the total. */
  by_category: { category_id: number | null; spent_cents: Cents }[]
  bookings?: Txn[]
  rows: Txn[]
  candidates: Txn[]
}

export interface RecurringItem {
  id: number
  name: string
  payee: string
  amount_cents: Cents
  cadence: string
  next_date: string
  category_id: number | null
  active: boolean
  monthly_cents: Cents
  last_seen: string | null
  /** Set for a savings account's interest: the amount follows the account's balance and APY. */
  interest?: HysaRow | null
  /** A loan's payment, found from the payments made. */
  loan?: boolean
  /** A loan payment that could be split between your loans. */
  splittable?: boolean
}

export interface HysaRow {
  id: string
  name: string
  institution: string
  balance_cents: Cents | null
  apy: Apy | null
  tracked: boolean
}

export interface Suggestion {
  payee: string
  name: string
  amount_cents: Cents
  cadence: string
  next_date: string
  last_date: string
  count: number
  category_id: number | null
}

export interface RecurringPage {
  items: RecurringItem[]
  /** Bills and deposits, all positive. `next` is the next bill. */
  summary: { due_out_cents: Cents; due_in_cents: Cents; year_out_cents: Cents; year_in_cents: Cents; next: { name: string; amount_cents: Cents; date: string } | null }
  suggestions: Suggestion[]
  hysa: HysaRow[]
  /** Every loan, with the share the servicer's own row gives when there is one. `active` is false once nothing is owed. */
  loans: { id: string; name: string; balance_cents: Cents | null; due_cents: Cents | null; active: boolean }[]
  cadences: { key: string; label: string }[]
}

export interface Rule {
  id: number
  field: string
  match: string
  pattern: string
  priority: number
  amount_min_cents: Cents | null
  amount_max_cents: Cents | null
  enabled: boolean
  match_count: number
  category_id: number
  /** Filed under these too; the money counts in category_id. */
  also_category_ids: number[]
  account_id: string | null
  account_name: string | null
}

export interface RulesPage {
  rules: Rule[]
  fields: { key: string; label: string }[]
  matches: { key: string; label: string }[]
}

// ---- Spending, Income, Investments, Accounts, Categories ----

export interface MonthInfo { start: string; key: string; label: string; current: boolean; day: number; days_in_month: number }
export type Series = [string, Cents][]

export interface SpendingPage {
  /** The first day on record in the accounts that count. */
  history_from?: string | null
  month: MonthInfo
  total_cents: Cents
  previous_cents: Cents
  trend: Series
  rows: CategorySpend[]
  /** Current month only: last month up to the same day. */
  previous_same_days_cents?: Cents | null
  bills_due_cents?: Cents
  budget_cents?: Cents | null
  /** What counts toward the budget, which nothing is left out of. */
  budget_spent_cents?: Cents
}

export interface SpendingCategoryPage {
  category: Category
  /** What each category under it took, and what's filed under it directly. */
  children?: { category_id: number; spent_cents: Cents; count: number }[]
  own_cents?: Cents
  own_count?: number
  month: MonthInfo
  spent_cents: Cents
  limit_cents: Cents | null
  trend: Series
  merchants: { payee: string; name: string; spent_cents: Cents; count: number }[]
  history_from?: string | null
  /** in_category_cents: the signed amount counted here (a split's lines in this category). */
  rows: (Txn & { in_category_cents?: Cents })[]
  more: boolean
}

export interface IncomeSource {
  id: number
  name: string
  cadence: string
  cadence_label: string
  status: "suggested" | "confirmed" | "dismissed"
  category_id: number | null
  typical_cents: Cents
  deposit_count: number
  last_seen: string
}

/** A category with the ones under it (see CategorySpend). */
export interface CategoryTotal {
  category_id: number | null
  total_cents: Cents
  count: number
  own_cents?: Cents
  own_count?: number
}

export interface IncomePage {
  by_category: CategoryTotal[]
  month: MonthInfo
  /** The month before, up to the same day (`previous_until`) while this one is still going. */
  previous_cents: Cents
  previous_until: string
  /** The day your bank history starts. */
  history_from?: string | null
  /** People who have paid you but aren't in `sources`, newest first. */
  payers: { payee: string; name: string; count: number; last_seen: string }[]
  average_cents: Cents
  /** The average before the latest full month (0: there was none). */
  average_before_cents: Cents
  /** How many full months the average covers. */
  average_months: number
  months: { month: string; total_cents: Cents; paychecks: Cents; interest: Cents; dividends: Cents; other: Cents }[]
  buckets: { key: "paychecks" | "interest" | "dividends" | "other"; label: string }[]
  sources: IncomeSource[]
}

/** A calendar year's income or spending. */
export interface Year {
  year: number
  years: number[]
  /** Set for the year under way: how far it goes. */
  through: string | null
  /** The first transaction in the accounts it's counted from. */
  history_from?: string | null
  total_cents: Cents
  months: Series
  by_category: CategoryTotal[]
  /** One per payer or merchant and category. */
  lines: { payee: string; name: string; category_id: number | null; total_cents: Cents; count: number }[]
}

export interface Perf {
  start: string
  finish: string
  start_value_cents: Cents
  end_value_cents: Cents
  change_cents: Cents
  contributions_cents: Cents
  gain_cents: Cents
  return_rate: number | null
}

export interface InvestHolding {
  id: number
  symbol: string | null
  name: string
  type: string
  quantity: string
  price_cents: Cents | null
  value_cents: Cents
  cost_basis_cents: Cents | null
  /** No source gave the cost, so it was worked out from the purchases ("deposits": partly from coins moved in) or typed by you ("yours"). */
  cost_from?: "purchases" | "deposits" | "yours" | null
  gain_cents: Cents | null
  period_change_cents: Cents | null
  accounts: string[]
  as_of: string
}

/** The shares of your portfolio you want things to be, saved for the accounts shown. */
export interface RebalancePlan {
  /** `key`: the symbol, or "id:7" for something without one. symbol and price_cents: typed by you, for something you don't own yet. */
  targets: { key: string; percent: number | null; symbol?: string | null; price_cents?: Cents | null }[]
  /** What pays for the buys. */
  pay: "deposit" | "cash" | "sell"
  /** What may be sold to pay; null is everything without a target. */
  from: string[] | null
  whole: boolean
}

export interface InvestPage {
  empty: boolean
  period: { key: string; from: string | null; to: string | null }
  /** The accounts this covers; null is all of them. */
  selected?: string[] | null
  rebalance?: RebalancePlan | null
  perf?: Perf
  chart: Series
  accounts: { id: string; name: string; institution: string; type_label: string; value_cents: Cents | null; gain_cents: Cents | null; return_rate: number | null; /** Cash and money market positions. */ cash_cents?: Cents | null }[]
  holdings: InvestHolding[]
  without_holdings?: string[]
  hsa?: { total_cents: Cents; invested_cents: Cents; cash_cents: Cents; year: number; contributed_cents: Cents; /** Some of the year is missing. */ at_least: boolean; withdrawals_ytd_cents: Cents }
}

/** "hsa_invest": where an HSA's cash is invested, so its deposits aren't new money. "other": not counted. */
export type TaxKind = "roth" | "traditional" | "hsa" | "hsa_invest" | "k401" | "other"
export type ContributionKind = "ira" | "hsa" | "k401"

/** What's typed in the 401(k) calculator. */
export interface CalcPlan {
  pay_cents: Cents | null
  paid: "weekly" | "biweekly" | "semimonthly" | "monthly"
  /** Null: not known. Empty: no match. */
  tiers: [rate: number, of: number][] | null
  /** The percent of your pay they add whatever you put in. */
  auto?: number | null
  true_up: boolean | null
  front: number | null
  /** A percent of your own to try. */
  mine: number | null
  next_payday: string | null
}

/** Money into a 401(k), IRA or HSA. */
export interface Deposit {
  id: string
  date: string
  text: string
  account_id: string
  account: string
  cents: Cents
  /** Your own part, without your employer's. */
  own_cents: Cents
  /** In a 401(k): it can be split with your employer. */
  splits: boolean
  /** Split by hand. */
  split: boolean
  /** The tax year it counts for; null: it doesn't. */
  year: number | null
  /** The ones it can be for. */
  years: number[]
  /** You picked it. */
  chosen: boolean
  why: string | null
  /** It can't be told; you're asked. */
  ask: boolean
}

export interface Contributions {
  today: string
  years: number[]
  y: {
    year: number
    deadline: string
    open: boolean
    limit_cents: Cents | null
    usual_cents: Cents | null
    catch_up: boolean
    family: boolean
    roth_limit_cents: Cents | null
    roth_cents: Cents
    total_cents: Cents
    employer_cents: Cents
    at_least: boolean
    /** account_id null: one that isn't linked. */
    lines: { account_id: string | null; name: string; institution: string; kind: TaxKind; cents: Cents; /** Your employer's, besides. */ employer_cents: Cents; typed: { id: number; cents: Cents; /** Null: not said. */ employer_cents: Cents | null; as_of: string } | null; since: string | null; complete: boolean; /** Its deposits may have employer money in them. */ whose: boolean; own_share: { from: string | null; share: number } | null; deposits: Deposit[] }[]
    ask: Deposit[]
    not_counted: Deposit[]
    sent: { ids: string[]; cents: Cents; last: string; from: string } | null
  }
  /** What still fits in the year before, until its deadline. */
  before: { year: number; left_cents: Cents; at_least: boolean; deadline: string } | null
  accounts: { id: string; name: string; institution: string; kind: TaxKind }[]
  birth_year: number | null
  own: { ira_cents: Cents | null; roth_cents: Cents | null; hsa_cents: Cents | null; k401_cents: Cents | null }
  /** For the 401(k) calculator: this year and the next. */
  calc: { plan: CalcPlan | null; so_far: { cents: Cents; sure: boolean }; years: ({ year: number; limit_cents: Cents; pay_cap_cents: Cents | null; /** The extra from 50, in the limit. */ catch_up_cents: Cents; /** Earning more makes that extra Roth. */ roth_over_cents: Cents | null; /** The IRS hasn't said yet: the last year's. */ guess: boolean } | null)[] } | null
}

export interface LoanTerms {
  rate_bps?: number | null
  payment_cents?: Cents | null
  average_payment_cents?: Cents | null
}

export interface LoansPage {
  loans: ({ id: string; name: string; institution: string; balance_cents: Cents | null; updated_on: string | null } & LoanTerms)[]
  owed_cents: Cents
  paid_12_cents: Cents
  paid_total_cents: Cents
  owed_series: Series
  payments: Series
  source: "loan" | "category" | "none"
}

export interface AccountFull extends Account {
  source_name: string
  account_type: string
  balance_date: string | null
  /** The last time it was asked and answered (for one kept by hand, the day of its newest balance). */
  updated_on?: string | null
  is_manual: boolean
  hidden: boolean
  include_in_spending: boolean
  apy?: Apy | null
  /** The rate you typed (APY for a HYSA, interest rate for a loan), when there is one. */
  typed_rate?: number | null
  /** For the two copies of a duplicate: what that source itself has. */
  stats?: { txns: number; first: string | null; last: string | null; holdings: number } | null
  /** "SimpleFIN", "Plaid", "Manual" or "Disconnected". */
  source: string
  /** On its own page: every service that still brings it in. */
  sources?: string[]
  /** Set when this is a second copy of another account; it's hidden and not counted. */
  duplicate_of: string | null
  /** The day you closed it: out of the lists and today's totals, its history kept. */
  closed_on?: string | null
}

export interface AccountsPage {
  groups: { key: string; label: string; total_cents: Cents; accounts: AccountFull[] }[]
  hidden: AccountFull[]
  closed?: AccountFull[]
  duplicates: (AccountFull & { kept: AccountFull })[]
  /** Pairs that look like one account but weren't sure enough to combine. */
  same_maybe?: { kept: AccountFull; duplicate: AccountFull; why: string }[]
  types: { key: string; label: string; group: string; group_label: string }[]
  last_sync_label: string
  /** As in Overview. */
  attention?: string[]
  today: string
}

export interface Apy {
  percent: number
  source: "yours" | "name" | "estimated"
  note: string
}

export interface AccountPage {
  last_sync_label: string
  more: boolean
  month: { key: string; label: string; current: boolean; start: string }
  month_count: number
  month_change_cents: Cents | null
  month_balance: { date: string; cents: Cents } | null
  estimated_until: string | null
  loan?: LoanTerms | null
  apy?: Apy | null
  holdings?: InvestHolding[]
  account: AccountFull
  history: Series
  /** The balances on record for an account kept by hand, newest first. */
  balances?: Series
  txn_count: number
  recent: Txn[]
  types: { key: string; label: string; group: string; group_label: string }[]
  today: string
}

export interface CategoryFull extends Category {
  archived: boolean
  txn_count: number
  rule_count: number
}

export interface SettingsInfo {
  last_sync_label: string
  dev_auth_bypass: boolean
}

export interface Splits {
  total_cents: Cents
  lines: { category_id: number; amount_cents: Cents; note: string | null }[]
}

/** What a change answers. `undo` puts it back, for the ones that can be. */
export type Msg = { message: string; undo?: () => Promise<Msg> }
const undoable = async (p: Promise<Msg & { undo_id?: string }>, undo: (id?: string) => Promise<Msg>): Promise<Msg> => {
  const r = await p
  // This very change: another window may have made one since.
  return { ...r, undo: () => undo(r.undo_id) }
}
/** What the server's form endpoints answer when asked for JSON. */
export type Done = { ok: true; message: string; location?: string }
type Form = Record<string, string | string[] | number | boolean | null | undefined>
declare global {
  interface Window {
    /** The pages you came through (static/theme.js), for the back arrows. */
    lumaurelTrail?: { record: () => void }
  }
}
const pairs = (f: Form): [string, string][] =>
  Object.entries(f).flatMap(([k, v]): [string, string][] =>
    v == null ? [] : Array.isArray(v) ? v.map((x) => [k, x] as [string, string]) : [[k, typeof v === "boolean" ? (v ? "1" : "0") : String(v)]],
  )

export const api = {
  sidebar: () => get<SidebarData>("/api/v1/sidebar"),
  overview: (month?: string) => get<Overview>(`/api/v1/overview${month ? `?month=${month}` : ""}`),
  /** The file with every transaction these filters find. */
  exportUrl: (params: Record<string, string | undefined>) => `/settings/export/transactions?${new URLSearchParams(Object.entries(params).filter((e): e is [string, string] => !!e[1]))}`,
  transactions: (params: Record<string, string | undefined>) => {
    const q = new URLSearchParams(Object.entries(params).filter((e): e is [string, string] => !!e[1]))
    return get<TxnPage>(`/api/v1/transactions?${q}`)
  },
  /** account_id "cash": your Cash account, made if there isn't one. balance: move that account's balance too. */
  addTransaction: (f: { account_id: string; name: string; amount: string; direction: "in" | "out"; date: string; category_id: number | null; note?: string; balance: boolean }) => post<Msg>("/api/v1/transactions", pairs(f)),
  editTransaction: (id: string, f: { name: string; amount: string; direction: "in" | "out"; date: string }) => post<Msg>(`/api/v1/transactions/${id}`, pairs(f)),
  deleteTransaction: (id: string) => post<Msg>(`/api/v1/transactions/${id}/delete`, []),
  // keepalive: leaving the page mid-sync doesn't cut the sync off.
  sync: () => post<{ status: string; message: string }>("/sync", [], true),
  /** always: also make a rule so future transactions from this payee get the category. */
  setCategory: (id: string, categoryId: number | null, always = false) =>
    undoable(post<Msg>(`/transactions/${id}/category`, pairs({ category_id: categoryId ?? "none", always: always ? "1" : undefined })), api.bulkUndo),
  /** The other categories it's filed under; replaces the ones it had. */
  setAlso: (id: string, ids: number[]) => undoable(post<Msg>(`/transactions/${id}/also`, pairs({ ids: ids.map(String) })), api.bulkUndo),
  /** One category again: the one it had before it was split. */
  removeSplit: (id: string) => undoable(post<Msg>(`/transactions/${id}/splits/remove`, []), api.bulkUndo),
  /** Let rules decide again; also removes a split. */
  splits: (id: string) => get<Splits>(`/api/v1/transactions/${id}/splits`),
  /** Lines are positive dollars ("12.50"); they must add up to the transaction exactly. */
  saveSplits: (id: string, lines: { category_id: number; amount: string }[]) =>
    undoable(
      post<Msg>(
        `/transactions/${id}/splits`,
        lines.flatMap((l, i): [string, string][] => [
          [`lines[${i}][category_id]`, String(l.category_id)],
          [`lines[${i}][amount]`, l.amount],
        ]),
      ),
      api.bulkUndo,
    ),
  // keepalive: a note is also saved as its panel closes, maybe on the way to another page.
  setNote: (id: string, note: string) => post<Msg>(`/transactions/${id}/note`, pairs({ note }), true),
  /** always: true also saves a rule per merchant for new ones, false leaves the merchant's others alone; left out, it's remembered as usual.
   *  also: the other categories they go under; left out, each keeps its own. */
  bulkCategory: (ids: string[], categoryId: number, always?: boolean, also?: number[]) =>
    undoable(post<Msg>("/transactions/bulk_category", pairs({ ids, category_id: categoryId, always: always ? "1" : undefined, also: also?.join(",") })), api.bulkUndo),
  /** Takes the Transactions list's filters. */
  review: (ignored = false, filters: Record<string, string | undefined> = {}) =>
    get<{ groups: ReviewGroup[] }>(`/api/v1/review?${new URLSearchParams(Object.entries({ ...filters, ignored: ignored ? "1" : undefined }).filter((e): e is [string, string] => !!e[1]))}`),
  ignoreReview: (ids: string[], always: boolean) => undoable(post<Msg>("/api/v1/review/ignore", pairs({ ids, always: always ? "1" : undefined })), api.undoIgnore),
  undoIgnore: (id?: string): Promise<Msg> => post<Msg>("/api/v1/review/undo", pairs({ undo_id: id })),
  ignoreNewOnes: (payee: string, on: boolean) => post<Msg>("/api/v1/review/new_ones", [["payee", payee], ["on", on ? "1" : "0"]]),
  restoreReview: (payee: string) => post<Msg>("/api/v1/review/restore", [["payee", payee]]),
  /** scope "merchant" renames every transaction from the same merchant. Empty name resets. */
  rename: (id: string, name: string, scope: "one" | "merchant") => post<Msg>(`/api/v1/transactions/${id}/rename`, pairs({ name, scope })),

  trips: () => get<{ trips: Trip[]; suggestions?: TripSuggestion[] }>("/api/v1/trips"),
  dismissTrip: (key: string) => post<Msg>("/api/v1/trips/dismiss", pairs({ key })),
  trip: (id: number) => get<TripDetail>(`/api/v1/trips/${id}`),
  createTrip: (f: TripInput & { ids?: string[] }) =>
    post<Msg & { id: number }>("/api/v1/trips", pairs(f)),
  updateTrip: (id: number, f: TripInput) => post<Msg>(`/api/v1/trips/${id}`, pairs(f)),
  deleteTrip: (id: number) => post<Msg>(`/api/v1/trips/${id}/delete`, []),
  addToTrip: (id: number, ids: string[]) => post<Msg>(`/api/v1/trips/${id}/add`, pairs({ ids })),
  removeFromTrip: (ids: string[]) => post<Msg>("/api/v1/trips/remove", pairs({ ids })),

  recurring: () => get<RecurringPage>("/api/v1/recurring"),
  saveRecurring: (id: number | null, f: Form) => post<Msg>(id == null ? "/api/v1/recurring" : `/api/v1/recurring/${id}`, pairs(f)),
  addInterest: (f: { account_id: string; apy: string }) => post<Msg>("/api/v1/recurring/interest", pairs(f)),
  splitRecurring: (id: number, parts: { account_id: string; amount: string }[]) =>
    post<Msg>(`/api/v1/recurring/${id}/split`, parts.flatMap((p): [string, string][] => [["account_id", p.account_id], ["amount", p.amount]])),
  deleteRecurring: (id: number) => post<Msg>(`/api/v1/recurring/${id}/delete`, []),
  dismissRecurring: (s: Suggestion) =>
    post<Msg>("/api/v1/recurring/dismiss", pairs({ payee: s.payee, name: s.name, amount_cents: s.amount_cents })).then((r): Msg => ({
      ...r,
      undo: () => post<Msg>("/api/v1/recurring/dismiss/undo", pairs({ payee: s.payee })),
    })),

  rules: () => get<RulesPage>("/api/v1/rules"),
  saveRule: (id: number | null, f: Form) => post<Msg>(id == null ? "/settings/rules" : `/settings/rules/${id}`, pairs(f)),
  deleteRule: (id: number) => undoable(post<Msg>(`/settings/rules/${id}/delete`, []), api.bulkUndo),
  /** What deleting it would do to its transactions, in words. Nothing is deleted. */
  previewDeleteRule: (id: number) => post<Msg>(`/settings/rules/${id}/delete`, [["preview", "1"]]),
  toggleRule: (id: number) => undoable(post<Msg>(`/api/v1/rules/${id}/toggle`, []), api.bulkUndo),
  rerunRules: () => post<Msg>("/settings/rules/rerun", []),

  /** hide: categories to leave out, "3,12,none". */
  spending: (month?: string, hide?: string) => {
    const q = new URLSearchParams({ ...(month && { month }), ...(hide && { hide }) })
    return get<SpendingPage>(`/api/v1/spending${q.size ? `?${q}` : ""}`)
  },
  incomeCategory: (id: number, month?: string) => get<SpendingCategoryPage>(`/api/v1/income/${id}${month ? `?month=${month}` : ""}`),
  spendingCategory: (id: number, month?: string) => get<SpendingCategoryPage>(`/api/v1/spending/${id}${month ? `?month=${month}` : ""}`),
  /** Empty limit removes it. Applies from this month on. */
  setLimit: (categoryId: number, month: string, limit: string) => post<Done>("/spending/limits", pairs({ category_id: categoryId, month, limit })),

  income: (month?: string) => get<IncomePage>(`/api/v1/income${month ? `?month=${month}` : ""}`),
  year: (kind: "income" | "spending", year?: string) => get<Year>(`/api/v1/${kind}/year${year ? `?year=${year}` : ""}`),
  confirmIncome: (id: number, categoryId: number | null) => post<Done>(`/income/sources/${id}/confirm`, pairs({ category_id: categoryId })),
  removePayer: (id: number) => post<Done>(`/income/sources/${id}/remove`, []),
  addPayer: (f: { payee: string; name: string; category_id: number | null }) => post<Done>("/income/sources/add", pairs(f)),

  investments: (p?: string, accounts: string[] = []) => get<InvestPage>(`/api/v1/investments?${new URLSearchParams(Object.entries({ p, account: accounts.join(",") }).filter((e): e is [string, string] => !!e[1]))}`),
  /** No accounts: the plan for all of them together. */
  saveRebalance: (accounts: string[], plan: RebalancePlan) => json<Done>("/api/v1/rebalance", { accounts, plan }),
  hsa: (p?: string) => get<InvestPage>(`/api/v1/hsa${p ? `?p=${p}` : ""}`),
  loans: () => get<LoansPage>("/api/v1/loans"),

  accounts: () => get<AccountsPage>("/api/v1/accounts"),
  account: (id: string, month?: string) => get<AccountPage>(`/api/v1/accounts/${id}${month ? `?month=${month}` : ""}`),
  createAccount: (f: { name: string; institution: string; account_type: string; balance: string; date: string }) => post<Done>("/accounts", pairs(f)),
  /** Only what changed; the rest stays as it's saved. */
  updateAccount: (id: string, f: { display_name?: string; account_type?: string; hidden?: boolean; include_in_spending?: boolean }) => post<Done>(`/accounts/${id}`, pairs(f)),
  /** was: the day of a balance being changed, which moves to `date`. */
  recordBalance: (id: string, balance: string, date: string, was?: string) => post<Done>(`/accounts/${id}/balances`, pairs({ balance, date, was })),
  deleteBalance: (id: string, date: string) => post<Done>(`/accounts/${id}/balances/delete`, pairs({ date })),
  /** Empty: open again. */
  closeAccount: (id: string, closed_on: string) => post<Done>(`/accounts/${id}/close`, pairs({ closed_on })),
  useThisCopy: (id: string) => post<Done>(`/accounts/${id}/duplicate/swap`, []),
  showAccount: (id: string) => post<Done>(`/accounts/${id}/show`, []),
  notADuplicate: (id: string) => post<Done>(`/accounts/${id}/duplicate/separate`, []),
  /** The order of every listed account, with the names, types and hiding that changed (nothing else is touched). */
  arrangeAccounts: (accounts: { id: string; name?: string; account_type?: string; hidden?: boolean }[]) => json<Done>("/api/v1/accounts/arrange", { accounts }),

  /** Is "require a passkey to turn off demo mode" on, and is this device locked into demo mode right now? */
  demoLock: () => get<{ required: boolean; locked: boolean }>("/api/v1/demo/lock"),
  setDemoLockRequired: (required: boolean, credential?: unknown) => json<Done>("/api/v1/demo/lock", { required, credential }),
  /** Demo mode was just turned on: lock it if the setting asks for that. */
  demoLockStart: () => json<{ locked: boolean }>("/api/v1/demo/lock/start", {}),
  demoLeaveOptions: () => json<{ options: unknown }>("/api/v1/demo/leave/options", {}),
  demoLeave: (credential: unknown) => json<Done>("/api/v1/demo/leave", { credential }),

  contributions: (kind: ContributionKind, year?: number) => get<Contributions>(`/api/v1/contributions?kind=${kind}${year ? `&year=${year}` : ""}`),
  saveContributionPlan: (f: CalcPlan) => json<Done>("/api/v1/contributions/plan", f),
  /** Your part in dollars; null: the account's split again. */
  splitContribution: (id: string, own: string | null) => json<Done>(`/api/v1/transactions/${id}/contribution/split`, { own }),
  saveOwnShare: (account_id: string, own_share: number | null, from: string | null = null) => json<Done>("/api/v1/contributions/share", { account_id, own_share, from }),
  saveContributionSettings: (f: { kind: ContributionKind; year: number; birth_year: string; family: boolean; limit: string; roth_limit: string; accounts: Record<string, TaxKind> }) => json<Done>("/api/v1/contributions/settings", f),
  /** What an account had taken for a year up to a day. account_id null: one that isn't linked. */
  saveContributionTotal: (f: { id: number | null; account_id: string | null; name: string; kind: TaxKind; year: number; amount: string; /** 401(k)s only. */ employer?: string; as_of: string }) => json<Done>("/api/v1/contributions/totals", f),
  deleteContributionTotal: (id: number) => json<Done>(`/api/v1/contributions/totals/${id}/delete`, {}),
  dismissSent: (ids: string[]) => json<Done>("/api/v1/contributions/sent/dismiss", { ids }),
  contribution: (id: string) => get<{ deposit: Deposit | null }>(`/api/v1/transactions/${id}/contribution`),
  /** 0: not a contribution. null: work it out again. */
  setContribution: (id: string, year: number | null) => json<Done>(`/api/v1/transactions/${id}/contribution`, { year }),

  cards: () => get<CardsPage>("/api/v1/cards"),
  /** null: back to what the card's name says. */
  saveCard: (id: string, rewards: SavedRewards | null) => json<Done>(`/api/v1/cards/${id}`, { rewards }),

  categories: () => get<{ categories: CategoryFull[] }>("/api/v1/categories"),
  /** One kind's category ids, in their new order. */
  arrangeCategories: (ids: number[]) => json<Done>("/settings/categories/arrange", { ids }),
  createCategory: (f: { name: string; kind: string; color: string; icon: string; parents: string; children?: string }) => post<Done & { id: number }>("/settings/categories", pairs(f)),
  /** parents: ids with commas between ("": none). */
  updateCategory: (id: number, f: { name: string; color: string; icon: string; parents: string; children?: string }) => post<Done>(`/settings/categories/${id}`, pairs(f)),
  deleteCategory: (id: number) => post<Done>(`/settings/categories/${id}/delete`, []),
  archiveCategory: (id: number, archived: boolean) => post<Done>(`/settings/categories/${id}/archive`, pairs({ archived: archived ? "1" : "0" })),

  settings: () => get<SettingsInfo>("/api/v1/settings"),
  setFeatured: (ids: (number | null)[]) => post<Done>("/spending/featured", pairs({ categories: ids.map((id) => id ?? "none").join(",") })),
  setBudget: (month: string, limit: string) => post<Done>("/spending/budget", pairs({ month, limit })),
  deleteAccount: (id: string) => post<Done>(`/accounts/${id}/delete`, []),
  /** How many transactions saving this rule would change. Nothing is saved. */
  previewRule: async (id: number | null, f: Record<string, string>) => {
    const r = await post<Done & { changes?: RuleChange[] }>(id == null ? "/settings/rules" : `/settings/rules/${id}`, pairs({ ...f, preview: "1" }))
    return { count: Number(r.message), changes: r.changes ?? [] }
  },
  differentAccounts: (keep: string, duplicate: string) => post<Done>("/accounts/duplicate/different", pairs({ keep, duplicate })),
  markDuplicate: (keep: string, duplicate: string) => post<Done>("/accounts/duplicate/add", pairs({ keep, duplicate })),
  saveApy: (id: string, rate: string) => post<Done>(`/accounts/${id}/apy`, pairs({ rate })),
  saveCost: (id: string, security_id: number, cost: string) => post<Done>(`/accounts/${id}/cost`, pairs({ security_id: String(security_id), cost })),
  saveLoanTerms: (id: string, rate: string, payment: string) => post<Done>(`/accounts/${id}/loan`, pairs({ rate, payment })),
  bulkUndo: (id?: string): Promise<Msg> => post<Msg>("/transactions/bulk_undo", pairs({ undo_id: id })),
}
