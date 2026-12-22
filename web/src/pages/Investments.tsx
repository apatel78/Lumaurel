import { Fragment, useEffect, useState, type ReactNode } from "react"
import { api, type InvestPage, type LoanTerms, type LoansPage } from "../api"
import { typeColor, cap, costBasis, payoff, dollars, longDate, money, pct, percents, securityTypeLabel, securityTypeOne, signed, price, shares, parseDate, toInput, txnDate } from "../format"
import { AreaChart } from "../components/Charts"
import { Failed, Loading, MonthBars, PageHead, PERIODS, Stat } from "../components/Bits"
import { FoldHead, useCollapsed } from "../components/Fold"
import type { PageProps } from "./types"

function Tabs({ page }: { page: string }) {
  return (
    <div className="seg" role="tablist" aria-label="Section">
      {[
        ["investments", "Investments"],
        ["hsa", "HSA"],
        ["loans", "Loans"],
      ].map(([k, l]) => (
        <a key={k} role="tab" href={`#/${k}`} aria-selected={page === k} className={page === k ? "on" : ""}>
          {l}
        </a>
      ))}
    </div>
  )
}

function PeriodPicker({ value, onChange }: { value: string; onChange: (p: string) => void }) {
  return (
    <div className="seg" role="group" aria-label="Period">
      {PERIODS.map((p) => (
        <button key={p} aria-pressed={value === p} onClick={() => onChange(p)}>
          {p === "ALL" ? "All" : p}
        </button>
      ))}
    </div>
  )
}

/** The file or bank's price, else what one share is worth at this value. */
const unitPrice = (h: { price_cents: number | null; value_cents: number; quantity: string }) =>
  h.price_cents ?? (Number(h.quantity) > 0 ? Math.round(h.value_cents / Number(h.quantity)) : null)

type HoldingRow = InvestPage["holdings"][number]
type SortKey = "holding" | "type" | "shares" | "price" | "avg" | "cost" | "share" | "value" | "gain" | "gainpct" | "period"

/** What one share cost on average, when the cost and the share count are both known. */
const avgCost = (h: HoldingRow) => (h.cost_basis_cents != null && Number(h.quantity) > 0 ? Math.round(h.cost_basis_cents / Number(h.quantity)) : null)
/** Where a cost came from when your institution didn't send one. */
const costHint = (h: HoldingRow) =>
  h.cost_from === "deposits"
    ? "Estimate: your institution doesn't send a cost. Coins you moved in count at their value that day, which may not be what you first paid."
    : h.cost_from === "purchases"
      ? "Your institution doesn't send a cost, so this is added up from your purchases."
      : h.cost_from === "yours"
        ? "The cost you entered."
        : undefined
const about = (h: HoldingRow) => (h.cost_from === "deposits" ? "≈" : "")
/** Total gain or loss as a percent of what was paid. */
const gainPct = (h: HoldingRow) => (h.gain_cents != null && h.cost_basis_cents ? (h.gain_cents / h.cost_basis_cents) * 100 : null)

/** What each column sorts by; a missing number (shown as a dash) always goes last. */
const sortValue = (key: SortKey, total: number): ((h: HoldingRow) => string | number | null) => {
  switch (key) {
    case "holding": return (h) => (h.symbol || h.name).toLowerCase()
    case "type": return (h) => securityTypeOne(h.type).toLowerCase()
    case "shares": return (h) => Number(h.quantity)
    case "price": return (h) => unitPrice(h)
    case "avg": return avgCost
    case "cost": return (h) => h.cost_basis_cents
    case "share": return (h) => h.value_cents / total
    case "value": return (h) => h.value_cents
    case "gain": return (h) => h.gain_cents
    case "gainpct": return gainPct
    case "period": return (h) => h.period_change_cents
  }
}

/** A column heading that sorts the table: click to sort, click again to flip. */
function SortTh({ k, label, right, hint, sort, onSort }: { k: SortKey; label: string; right?: boolean; hint?: string; sort: { key: SortKey; dir: 1 | -1 } | null; onSort: (k: SortKey) => void }) {
  const on = sort?.key === k
  return (
    <th className={right ? "r" : undefined} aria-sort={on ? (sort!.dir === 1 ? "ascending" : "descending") : "none"} title={hint}>
      <button type="button" className="sort-btn" onClick={() => onSort(k)}>
        {label}
        <span className="sort-arrow" aria-hidden="true">{on ? (sort!.dir === 1 ? "▲" : "▼") : ""}</span>
      </button>
    </th>
  )
}

const tone = (v: number | null) => (v == null ? "muted" : v >= 0 ? "good" : "bad")

/** Only what your institution doesn't send can be typed; cash costs what it's worth. */
const canTypeCost = (h: HoldingRow) => h.type !== "cash" && (h.cost_basis_cents == null || !!h.cost_from)

/** What you paid in total for one holding. */
function CostForm({ h, onSave, onDone }: { h: HoldingRow; onSave: (securityId: number, cost: string) => Promise<boolean>; onDone: () => void }) {
  const yours = h.cost_from === "yours"
  const [cost, setCost] = useState(yours ? toInput(h.cost_basis_cents) : "")
  const save = async (value: string) => {
    if (await onSave(h.id, value)) onDone()
  }
  return (
    <form
      className="cost-form"
      onKeyDown={(e) => e.key === "Escape" && onDone()}
      onSubmit={(e) => {
        e.preventDefault()
        save(cost)
      }}
    >
      <label>
        <span>
          Total you paid for {shares(Number(h.quantity))} {h.symbol && h.symbol.length < 6 ? h.symbol : "shares"}
        </span>
        <input className="input" autoFocus required inputMode="decimal" maxLength={14} placeholder={h.cost_basis_cents != null ? toInput(h.cost_basis_cents) : "1250.00"} value={cost} onChange={(e) => setCost(e.target.value)} />
      </label>
      <button className="btn-accent">Save</button>
      {yours && (
        <button type="button" className="btn-ghost" onClick={() => save("")}>
          Remove my cost
        </button>
      )}
      <button type="button" className="btn-ghost" onClick={onDone}>
        Cancel
      </button>
    </form>
  )
}

/** `scope` "account" is one account's page: no account names under each holding, and shares are of that account. */
export function Holdings({ d, period = true, scope = "all", onCost }: { d: Pick<InvestPage, "holdings" | "without_holdings"> & { selected?: string | null }; period?: boolean; scope?: "all" | "account"; onCost?: (securityId: number, cost: string) => Promise<boolean> }) {
  const total = d.holdings.reduce((s, h) => s + h.value_cents, 0) || 1
  const byType = new Map<string, number>()
  for (const h of d.holdings) byType.set(h.type, (byType.get(h.type) ?? 0) + h.value_cents)
  const types = [...byType.entries()].sort((a, b) => b[1] - a[1])
  const slices = percents(types.map(([, v]) => v / total))
  const { isShut, toggle } = useCollapsed()
  const shut = isShut("holdings")
  const [costFor, setCostFor] = useState<number | null>(null)
  const oneAccount = scope === "account" || !!d.selected
  const [sort, setSort] = useState<{ key: SortKey; dir: 1 | -1 } | null>(null)
  // Words start A to Z, numbers biggest first; the same column again flips it.
  const onSort = (key: SortKey) => setSort((s) => (s?.key === key ? { key, dir: (s.dir * -1) as 1 | -1 } : { key, dir: key === "holding" || key === "type" ? 1 : -1 }))
  const rows = !sort
    ? d.holdings
    : [...d.holdings].sort((a, b) => {
        const get = sortValue(sort.key, total)
        const x = get(a)
        const y = get(b)
        if (x == null || y == null) return x == null ? (y == null ? 0 : 1) : -1
        return (x < y ? -1 : x > y ? 1 : 0) * sort.dir
      })
  return (
    <section className="tx-card">
      <div className="tx-head">
        <FoldHead title="Holdings" shut={shut} onToggle={() => toggle("holdings")} />
        {!shut && (
          <div className="alloc" style={{ width: 320, maxWidth: "100%", display: types.length ? undefined : "none" }} role="img" aria-label={`Allocation: ${types.map(([t], i) => `${securityTypeLabel(t)} ${slices[i]}%`).join(", ")}`}>
            {types.map(([t, v], i) => (
              <div key={t} title={securityTypeLabel(t)} style={{ flex: `${v / total} 1 0`, background: typeColor(t) }}>
                {v / total > 0.12 ? `${slices[i]}%` : ""}
              </div>
            ))}
          </div>
        )}
      </div>
      {!shut && types.length > 0 && (
        <ul className="alloc-key">
          {types.map(([t], i) => (
            <li key={t}>
              <span className="sw" style={{ background: typeColor(t) }} />
              {securityTypeLabel(t)} <span className="muted num">{slices[i]}%</span>
            </li>
          ))}
        </ul>
      )}
      {!shut && (
        <>
          <div className="tx-scroll">
            <table className={onCost ? "tx tx-hold" : "tx tx-hold no-cost"}>
              <thead>
                <tr>
                  <SortTh k="holding" label="Holding" sort={sort} onSort={onSort} />
                  <SortTh k="type" label="Type" sort={sort} onSort={onSort} />
                  <SortTh k="shares" label="Shares" right sort={sort} onSort={onSort} />
                  <SortTh k="price" label="Price" right hint="The latest price per share your institution reported at the last update. It is not what you paid." sort={sort} onSort={onSort} />
                  <SortTh k="avg" label="Avg cost" right hint="What you paid per share on average: cost basis divided by shares." sort={sort} onSort={onSort} />
                  <SortTh k="cost" label="Cost basis" right hint="The total you paid for these shares, as your institution reports it." sort={sort} onSort={onSort} />
                  <SortTh k="value" label="Value" right sort={sort} onSort={onSort} />
                  <SortTh k="share" label={oneAccount ? "% of account" : "% of total"} right sort={sort} onSort={onSort} />
                  <SortTh k="gain" label="Total gain/loss" right hint="Value minus cost basis." sort={sort} onSort={onSort} />
                  <SortTh k="gainpct" label="% gain/loss" right hint="Total gain or loss as a percent of the cost basis." sort={sort} onSort={onSort} />
                  {period && <SortTh k="period" label="This period" right sort={sort} onSort={onSort} />}
                </tr>
              </thead>
              <tbody>
                {rows.map((h) => (
                  <Fragment key={`${h.id}-${h.accounts.join()}`}>
                  <tr>
                    <td>
                      <div className="merchant hold-name">
                        {h.symbol && <span className="ticker" style={{ color: typeColor(h.type), background: `${typeColor(h.type)}1f` }}>{h.symbol}</span>} <span className="hold-title" title={h.name}>{h.name}</span>
                      </div>
                    </td>
                    <td className="muted">{securityTypeOne(h.type)}</td>
                    <td className="r num muted">{h.type === "cash" ? "—" : shares(Number(h.quantity))}</td>
                    <td className="r num muted">{unitPrice(h) != null ? price(unitPrice(h)!) : "—"}</td>
                    <td className="r num muted" title={costHint(h)}>{avgCost(h) != null ? about(h) + price(avgCost(h)!) : "—"}</td>
                    <td className="r num muted" title={costHint(h)}>
                      {onCost && canTypeCost(h) ? (
                        <button type="button" className="cost-btn num" aria-expanded={costFor === h.id} aria-label={`${h.cost_basis_cents != null ? "Change" : "Add"} the cost of ${h.symbol || h.name}`} onClick={() => setCostFor(costFor === h.id ? null : h.id)}>
                          {h.cost_basis_cents != null ? about(h) + money(h.cost_basis_cents) : "Add cost"}
                        </button>
                      ) : h.cost_basis_cents != null ? about(h) + money(h.cost_basis_cents) : "—"}
                    </td>
                    <td className="r num">{money(h.value_cents)}</td>
                    <td className="r num muted">{((h.value_cents / total) * 100).toFixed(1)}%</td>
                    <td className={`r num ${tone(h.gain_cents)}`}>{h.gain_cents == null ? "—" : signed(h.gain_cents, dollars)}</td>
                    <td className={`r num ${tone(gainPct(h))}`}>{gainPct(h) == null ? "—" : `${gainPct(h)! >= 0 ? "+" : "−"}${Math.abs(gainPct(h)!).toFixed(2)}%`}</td>
                    {period && <td className={`r num ${tone(h.period_change_cents)}`}>{h.period_change_cents == null ? "—" : signed(h.period_change_cents, dollars)}</td>}
                  </tr>
                  {onCost && costFor === h.id && (
                    <tr className="cost-row">
                      <td colSpan={period ? 11 : 10}>
                        <CostForm h={h} onSave={onCost} onDone={() => setCostFor(null)} />
                      </td>
                    </tr>
                  )}
                  </Fragment>
                ))}
              </tbody>
            </table>
            {d.holdings.length === 0 && <div className="empty">No holdings reported for these accounts</div>}
          </div>
          {!!d.without_holdings?.length && <div className="tx-foot">No holdings detail from: {d.without_holdings.join(", ")}. Their balances still count.</div>}
        </>
      )}
    </section>
  )
}

function Perf({ d, label, picker }: { d: InvestPage; label: string; picker?: ReactNode }) {
  const p = d.perf!
  return (
    <section className="card">
      <div className="card-head">
        <div>
          <h2>{label}</h2>
          <p className="sub">
            {longDate(p.start)} – {longDate(p.finish)}
          </p>
        </div>
        {picker}
      </div>
      <AreaChart points={d.chart} label={`${label} went from ${money(p.start_value_cents)} to ${money(p.end_value_cents)}`} />
    </section>
  )
}

function useInvest(kind: "investments" | "hsa", version: number) {
  const [period, setPeriod] = useState<string | undefined>()
  const [account, setAccount] = useState<string | undefined>()
  const [d, setD] = useState<InvestPage | null>(null)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    ;(kind === "hsa" ? api.hsa(period) : api.investments(period, account)).then(setD, (e: Error) => setError(e.message))
  }, [kind, period, account, version])
  return { d, error, setPeriod, account, setAccount }
}

/** "Over the last year", "So far this year"… for the period buttons, or "Since Dec 18" when the balances don't go back that far. */
export function periodPhrase(k: string, start: string, finish: string) {
  const f = parseDate(finish)
  const back = (days: number) => new Date(f.getFullYear(), f.getMonth(), f.getDate() - days)
  const phrases: Record<string, [string, Date]> = {
    "1M": ["Over the last month", back(28)],
    "3M": ["Over the last 3 months", back(89)],
    YTD: ["So far this year", new Date(f.getFullYear(), 0, 1)],
    "1Y": ["Over the last year", back(364)],
  }
  const [text, from] = phrases[k] ?? []
  // A few days short (a weekend, a holiday) is still the period.
  const late = from && (parseDate(start).getTime() - from.getTime()) / 86_400_000 > 5
  return text && !late ? text : `Since ${txnDate(start)}`
}

export function InvestmentsPage({ version }: PageProps) {
  const { d, error, setPeriod, account, setAccount } = useInvest("investments", version)
  if (error) return <Failed error={error} />
  if (!d) return <Loading />
  const history = d.chart.length > 1
  const cost = costBasis(d.holdings)
  const cash = d.empty ? 0 : d.accounts.reduce((s, a) => s + (a.cash_cents ?? 0), 0)
  return (
    <>
      <PageHead title="Investments">
        <Tabs page="investments" />
      </PageHead>
      {d.empty ? (
        <div className="card empty">No investment accounts yet. <a href="/settings/connections">Connect a brokerage</a> or <a href="#/accounts?add=1">add one by hand</a></div>
      ) : (
        <>
          <div className="kpis">
            <Stat label="Value" value={dollars(d.perf!.end_value_cents)} />
            <Stat label="Change" rate={history && d.perf!.start_value_cents > 0 ? d.perf!.change_cents / d.perf!.start_value_cents : null} value={history ? signed(d.perf!.change_cents, dollars) : "—"} tone={!history ? undefined : d.perf!.change_cents >= 0 ? "good" : "bad"} sub={!history ? "Not enough history yet" : periodPhrase(d.period.key, d.perf!.start, d.perf!.finish)} />
            <Stat label="Market gain" rate={history ? d.perf!.return_rate : null} value={history ? signed(d.perf!.gain_cents, dollars) : "—"} tone={!history ? undefined : d.perf!.gain_cents >= 0 ? "good" : "bad"} sub={!history ? "Not enough history yet" : periodPhrase(d.period.key, d.perf!.start, d.perf!.finish)} />
            <Stat label="Gain on cost" rate={cost && cost.cost_cents > 0 ? cost.gain_cents / cost.cost_cents : null} value={cost ? signed(cost.gain_cents, dollars) : "—"} tone={!cost ? undefined : cost.gain_cents >= 0 ? "good" : "bad"} sub={cost ? <span title={`On ${dollars(cost.cost_cents)} cost basis${cost.missing ? `; ${cost.missing} holdings have no cost basis and are left out` : ""}`}>Since you bought them</span> : "No cost basis reported"} />
          </div>
          <div className="row">
            <div className="acct-chart" style={{ flex: "2 1 520px", minWidth: 0, display: "flex", flexDirection: "column" }}>
              <Perf d={d} label={account ? d.accounts.find((a) => a.id === account)?.name ?? "Account" : "All investments"} picker={<PeriodPicker value={d.period.key} onChange={setPeriod} />} />
            </div>
            <section className="card acct-side" style={{ flex: "1 1 320px" }}>
              <h2>Accounts</h2>
              <div className="acct-scroll">
              <ul className="rec-list">
                <li className={`rec acct-pick ${!account ? "on" : ""}`}>
                  <button className="grow link-btn" aria-pressed={!account} onClick={() => setAccount(undefined)}>
                    <div className="t">All accounts</div>
                    {cash > 0 && <div className="s">{dollars(cash)} not invested</div>}
                  </button>
                </li>
                {d.accounts.map((a) => (
                  <li key={a.id} className={`rec acct-pick ${account === a.id ? "on" : ""}`}>
                    <button className="grow link-btn" aria-pressed={account === a.id} onClick={() => setAccount(a.id)}>
                      <div className="t">{a.name}</div>
                      <div className="s">
                        {a.institution} · {a.type_label}
                      </div>
                      {!!a.cash_cents && <div className="s">{dollars(a.cash_cents)} not invested</div>}
                    </button>
                    <div style={{ textAlign: "right" }}>
                      <div className="num">{a.value_cents != null ? dollars(a.value_cents) : "—"}</div>
                      {history && a.gain_cents != null && (
                        <div className={`num ${a.gain_cents >= 0 ? "good" : "bad"}`} style={{ fontSize: 12 }}>
                          {signed(a.gain_cents, dollars)}
                          {a.return_rate != null && ` · ${pct(a.return_rate)}`}
                        </div>
                      )}
                    </div>
                  </li>
                ))}
              </ul>
              </div>
            </section>
          </div>
          <Holdings d={d} />
        </>
      )}
    </>
  )
}

export function HsaPage({ version }: PageProps) {
  const { d, error, setPeriod } = useInvest("hsa", version)
  if (error) return <Failed error={error} />
  if (!d) return <Loading />
  const h = d.hsa
  return (
    <>
      <PageHead title="HSA">
        <Tabs page="hsa" />
      </PageHead>
      {d.empty || !h ? (
        <div className="card empty">No HSA account yet. <a href="/settings/connections">Connect one</a>, or <a href="#/accounts?add=1">add it by hand</a> (type “HSA”)</div>
      ) : (
        <>
          <div className="kpis">
            <Stat label="Balance" value={dollars(h.total_cents)} sub={d.holdings.length ? `${dollars(h.invested_cents)} invested · ${dollars(h.cash_cents)} cash` : undefined} />
            <Stat label={`${h.year} deposits`} value={dollars(h.deposits_ytd_cents)} tone="good" />
            <Stat label={`${h.year} withdrawals`} value={dollars(h.withdrawals_ytd_cents)} />
            <Stat label="Market gain" rate={d.chart.length > 1 ? d.perf!.return_rate : null} value={d.chart.length > 1 ? signed(d.perf!.gain_cents, dollars) : "—"} tone={d.chart.length < 2 ? undefined : d.perf!.gain_cents >= 0 ? "good" : "bad"} sub={d.chart.length < 2 ? "Not enough history yet" : periodPhrase(d.period.key, d.perf!.start, d.perf!.finish)} />
          </div>
          <Perf d={d} label="HSA value" picker={<PeriodPicker value={d.period.key} onChange={setPeriod} />} />
          <Holdings d={d} />
        </>
      )}
    </>
  )
}

/** "paid off in 3 years 2 months", from the typed rate and payment (or what's been paid lately). */
export function payoffLine(balance: number | null, terms: LoanTerms) {
  const payment = terms.payment_cents ?? terms.average_payment_cents
  if (balance == null || terms.rate_bps == null || !payment) return null
  const p = payoff(balance, terms.rate_bps, payment)
  if (!p) return balance > 0 ? "the payment doesn't cover the interest" : null
  const [y, m] = [Math.floor(p.months / 12), p.months % 12]
  const span = [y && `${y} year${y === 1 ? "" : "s"}`, m && `${m} month${m === 1 ? "" : "s"}`].filter(Boolean).join(" ")
  return `paid off in ${span}, ${dollars(p.interest_cents)} more in interest`
}

/** The points inside a period counted back from today (months by calendar days, like the other charts). */
function withinPeriod(points: [string, number][], period: string): [string, number][] {
  const now = new Date()
  const iso = (t: Date) => `${t.getFullYear()}-${String(t.getMonth() + 1).padStart(2, "0")}-${String(t.getDate()).padStart(2, "0")}`
  const back = (days: number) => iso(new Date(now.getFullYear(), now.getMonth(), now.getDate() - days))
  const from = period === "1M" ? back(30) : period === "3M" ? back(91) : period === "1Y" ? back(365) : period === "YTD" ? `${now.getFullYear()}-01-01` : ""
  return points.filter(([day]) => day >= from)
}

export function LoansPage({ version }: PageProps) {
  const [d, setD] = useState<LoansPage | null>(null)
  const [period, setPeriod] = useState("ALL")
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    api.loans().then(setD, (e: Error) => setError(e.message))
  }, [version])
  if (error) return <Failed error={error} />
  if (!d) return <Loading />
  return (
    <>
      <PageHead title="Loans">
        <Tabs page="loans" />
      </PageHead>
      {d.loans.length === 0 ? (
        <div className="card empty">No loans yet. <a href="/settings/connections">Connect your servicer</a>, or <a href="#/accounts?add=1">add the loan by hand</a> (type “Loan”)</div>
      ) : (
        <>
          <div className="kpis">
            <Stat label="Owed" value={dollars(d.owed_cents)} sub={`${d.loans.length} loan${d.loans.length === 1 ? "" : "s"}`} />
            <Stat label="Paid, last 12 months" value={dollars(d.paid_12_cents)} tone="good" />
            <Stat label="Paid, all time" value={dollars(d.paid_total_cents)} />
          </div>
          <div className="row">
            <section className="card" style={{ flex: "2 1 480px" }}>
              <div className="card-head">
                <h2>Amount owed</h2>
                {d.owed_series.length > 1 && <PeriodPicker value={period} onChange={setPeriod} />}
              </div>
              {d.owed_series.length < 2 ? (
                <div className="empty">Not enough balance history yet</div>
              ) : withinPeriod(d.owed_series, period).length < 2 ? (
                <div className="empty">Not enough balances in this period. Try a wider one.</div>
              ) : (
                <AreaChart points={withinPeriod(d.owed_series, period)} label="Amount owed over time" />
              )}
            </section>
            <section className="card" style={{ flex: "1 1 320px" }}>
              <div className="card-head">
                <h2>Payments by month</h2>
              </div>
              <MonthBars points={d.payments} label="Loan payments by month" color="var(--good)" />
              <p className="note">
                {d.source === "loan" ? "From the loan accounts' own transactions" : d.source === "category" ? "From payments to your loan servicer" : "No payments found yet"}
              </p>
            </section>
          </div>
          <section className="card">
            <h2>Loans</h2>
            <ul className="rec-list">
              {d.loans.map((l) => (
                <li key={l.id} className="rec">
                  <a className="grow" href={`#/accounts/${l.id}`}>
                    <div className="t">{l.name}</div>
                    <div className="s">
                      {l.institution}
                      {l.balance_date && ` · Updated ${longDate(l.balance_date)}`}
                      {l.rate_bps != null && ` · ${l.rate_bps / 100}%`}
                      {payoffLine(l.balance_cents, l) && ` · ${cap(payoffLine(l.balance_cents, l)!)}`}
                    </div>
                  </a>
                  <div className="num amt">{l.balance_cents != null ? dollars(l.balance_cents) : "—"}</div>
                </li>
              ))}
            </ul>
          </section>
        </>
      )}
    </>
  )
}
