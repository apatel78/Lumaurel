import { usePhone } from "../components/Phone"
import { useLoad } from "../components/load"
import { Fragment, useState, type ReactNode } from "react"
import { api, type InvestPage, type LoanTerms, type LoansPage } from "../api"
import { typeColor, cap, costBasis, payoff, money, shortDate, pct, percents, securityTypeLabel, securityTypeOne, shareOf, signed, shares, parseDate, toInput, txnDate, within } from "../format"
import { AreaChart } from "../components/Charts"
import { MonthBars, PageHead, PERIODS, Stat } from "../components/Bits"
import { ContributionsCard } from "../components/Contributions"
import { Card, FoldCard, FoldHead, useCollapsed } from "../components/Fold"
import { Rebalance } from "../components/Rebalance"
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
const avgCost = (h: HoldingRow) => (h.type !== "cash" && h.cost_basis_cents != null && Number(h.quantity) > 0 ? Math.round(h.cost_basis_cents / Number(h.quantity)) : null)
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
// Cash is worth what it is: no average cost, and no gain of "+$0".
const flatCash = (h: HoldingRow) => h.type === "cash" && !h.gain_cents
const gainOf = (h: HoldingRow) => (flatCash(h) ? null : h.gain_cents)
const gainPct = (h: HoldingRow) => (!flatCash(h) && h.gain_cents != null && h.cost_basis_cents ? (h.gain_cents / h.cost_basis_cents) * 100 : null)

/** What each column sorts by; a missing number (shown as a dash) always goes last. */
/** Cash shows a dash for these, so it sorts last with the others that have none. */
const bought = <T,>(get: (h: HoldingRow) => T) => (h: HoldingRow) => (h.type === "cash" ? null : get(h))

const sortValue = (key: SortKey, total: number): ((h: HoldingRow) => string | number | null) => {
  switch (key) {
    case "holding": return (h) => (h.symbol || h.name).toLowerCase()
    case "type": return (h) => securityTypeOne(h.type).toLowerCase()
    case "shares": return bought((h) => Number(h.quantity))
    case "price": return bought((h) => unitPrice(h))
    case "avg": return avgCost
    case "cost": return (h) => h.cost_basis_cents
    case "share": return (h) => h.value_cents / total
    case "value": return (h) => h.value_cents
    case "gain": return gainOf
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

const pctText = (v: number) => `${v >= 0 ? "+" : "−"}${Math.abs(v).toFixed(2)}%`

/** One holding on a phone: what it is and what it's worth. A tap shows the rest of what the table has. */
function PhoneHolding({ h, total, period, of, onCost, editing, onEdit }: { h: HoldingRow; total: number; period: boolean; of: string; onCost?: (securityId: number, cost: string) => Promise<boolean>; editing: boolean; onEdit: (on: boolean) => void }) {
  const [open, setOpen] = useState(false)
  const [gain, percent] = [gainOf(h), gainPct(h)]
  const facts: [string, ReactNode][] = [
    ["Type", securityTypeOne(h.type)],
    ...(h.type === "cash" ? [] : ([["Shares", shares(Number(h.quantity))], ["Price", unitPrice(h) != null ? money(unitPrice(h)!) : "—"], ["Average cost", avgCost(h) != null ? about(h) + money(avgCost(h)!) : "—"]] as [string, ReactNode][])),
    ["Cost basis", h.cost_basis_cents != null ? about(h) + money(h.cost_basis_cents) : "—"],
    [`% of ${of}`, shareOf(h.value_cents, total)],
    ...(period ? ([["This period", <span className={tone(h.period_change_cents)}>{h.period_change_cents == null ? "—" : signed(h.period_change_cents)}</span>]] as [string, ReactNode][]) : []),
  ]
  return (
    <li>
      <button type="button" className="prow" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="prow-what">
          <span className="t">{h.name}</span>
          <span className="s">
            {h.symbol && <span className="ticker" style={{ "--type": typeColor(h.type), background: `${typeColor(h.type)}1f` } as React.CSSProperties}>{h.symbol}</span>}
            {h.type !== "cash" && <span>{shares(Number(h.quantity))} shares</span>}
          </span>
        </span>
        <span className="num prow-amt">
          {money(h.value_cents)}
          {gain != null && <span className={`s ${tone(gain)}`}>{signed(gain)}{percent != null && ` (${pctText(percent)})`}</span>}
        </span>
      </button>
      {open && (
        <div className="hold-more">
          <dl>
            {facts.map(([k, v]) => (
              <div key={k}>
                <dt>{k}</dt>
                <dd className="num">{v}</dd>
              </div>
            ))}
          </dl>
          {onCost && canTypeCost(h) && (editing ? <CostForm h={h} onSave={onCost} onDone={() => onEdit(false)} /> : (
            <button type="button" className="btn-outline" onClick={() => onEdit(true)}>
              {h.cost_basis_cents != null ? "Change cost" : "Add cost"}
            </button>
          ))}
        </div>
      )}
    </li>
  )
}

/** `scope` "account" is one account's page: no account names under each holding, and shares are of that account. */
export function Holdings({ d, period: asked = true, scope = "all", onCost }: { d: Pick<InvestPage, "holdings" | "without_holdings"> & { selected?: string[] | null }; period?: boolean; scope?: "all" | "account"; onCost?: (securityId: number, cost: string) => Promise<boolean> }) {
  // Nothing to say in it yet: too little history.
  const period = asked && d.holdings.some((h) => h.period_change_cents != null)
  const total = d.holdings.reduce((s, h) => s + h.value_cents, 0) || 1
  const byType = new Map<string, number>()
  for (const h of d.holdings) byType.set(h.type, (byType.get(h.type) ?? 0) + h.value_cents)
  const types = [...byType.entries()].sort((a, b) => b[1] - a[1])
  const slices = percents(types.map(([, v]) => v / total))
  const { isShut, toggle } = useCollapsed()
  const shut = isShut("holdings")
  const [costFor, setCostFor] = useState<number | null>(null)
  const phone = usePhone()
  const oneAccount = scope === "account" || d.selected?.length === 1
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
          <div className="alloc" style={{ width: 320, maxWidth: "100%", display: types.length ? undefined : "none" }} role="img" aria-label={`Allocation: ${types.map(([t], i) => `${securityTypeLabel(t)} ${slices[i] || "<0.1"}%`).join(", ")}`}>
            {types.map(([t, v], i) => (
              <div key={t} title={securityTypeLabel(t)} style={{ flex: `${v / total} 1 0`, background: typeColor(t) }}>
                {v / total > 0.13 ? `${slices[i]}%` : ""}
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
              {securityTypeLabel(t)} <span className="muted num">{slices[i] || "<0.1"}%</span>
            </li>
          ))}
        </ul>
      )}
      {!shut && (
        <>
          {phone ? (
            <>
              {d.holdings.length > 1 && (
                <div className="hold-sort">
                  <select className="select" aria-label="Sort holdings" value={sort?.key ?? ""} onChange={(e) => setSort(e.target.value ? { key: e.target.value as SortKey, dir: e.target.value === "holding" ? 1 : -1 } : null)}>
                    <option value="">Sort by value</option>
                    <option value="holding">Sort by name</option>
                    <option value="gain">Sort by gain or loss</option>
                    <option value="gainpct">Sort by % gain or loss</option>
                    {period && <option value="period">Sort by this period</option>}
                  </select>
                </div>
              )}
              <ul className="holds">
                {rows.map((h) => (
                  <PhoneHolding key={`${h.id}-${h.accounts.join()}`} h={h} total={total} period={period} of={oneAccount ? "account" : "total"} onCost={onCost} editing={costFor === h.id} onEdit={(on) => setCostFor(on ? h.id : null)} />
                ))}
              </ul>
              {d.holdings.length === 0 && <div className="empty">No holdings reported for these accounts</div>}
            </>
          ) : (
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
                        {h.symbol && <span className="ticker" style={{ "--type": typeColor(h.type), background: `${typeColor(h.type)}1f` } as React.CSSProperties}>{h.symbol}</span>} <span className="hold-title" title={h.name}>{h.name}</span>
                      </div>
                    </td>
                    <td className="muted">{securityTypeOne(h.type)}</td>
                    <td className="r num muted">{h.type === "cash" ? "—" : shares(Number(h.quantity))}</td>
                    <td className="r num muted">{h.type !== "cash" && unitPrice(h) != null ? money(unitPrice(h)!) : "—"}</td>
                    <td className="r num muted" title={costHint(h)}>{avgCost(h) != null ? about(h) + money(avgCost(h)!) : "—"}</td>
                    <td className="r num muted" title={costHint(h)}>
                      {onCost && canTypeCost(h) ? (
                        <button type="button" className="cost-btn num" aria-expanded={costFor === h.id} aria-label={`${h.cost_basis_cents != null ? "Change" : "Add"} the cost of ${h.symbol || h.name}`} onClick={() => setCostFor(costFor === h.id ? null : h.id)}>
                          {h.cost_basis_cents != null ? about(h) + money(h.cost_basis_cents) : "Add cost"}
                        </button>
                      ) : h.cost_basis_cents != null ? about(h) + money(h.cost_basis_cents) : "—"}
                    </td>
                    <td className="r num">{money(h.value_cents)}</td>
                    <td className="r num muted">{shareOf(h.value_cents, total)}</td>
                    <td className={`r num ${tone(gainOf(h))}`}>{gainOf(h) == null ? "—" : signed(gainOf(h)!)}</td>
                    <td className={`r num ${tone(gainPct(h))}`}>{gainPct(h) == null ? "—" : `${gainPct(h)! >= 0 ? "+" : "−"}${Math.abs(gainPct(h)!).toFixed(2)}%`}</td>
                    {period && <td className={`r num ${tone(h.period_change_cents)}`}>{h.period_change_cents == null ? "—" : signed(h.period_change_cents)}</td>}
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
          )}
          {!!d.without_holdings?.length && <div className="tx-foot">No holdings detail from: {d.without_holdings.join(", ")}. Their balances still count.</div>}
        </>
      )}
    </section>
  )
}

function Perf({ d, label, picker }: { d: InvestPage; label: string; picker?: ReactNode }) {
  const p = d.perf!
  return (
    <Card title={label} sub={<span className="sub">{shortDate(p.start)} – {shortDate(p.finish)}</span>} head={picker}>
      <AreaChart points={d.chart} label={`${label} went from ${money(p.start_value_cents)} to ${money(p.end_value_cents)}`} />
    </Card>
  )
}

function useInvest(kind: "investments" | "hsa", version: number) {
  const [period, setPeriod] = useState<string | undefined>()
  /** The accounts to count; none picked is all of them. */
  const [picked, setPicked] = useState<string[]>([])
  const { d, trouble, waiting } = useLoad<InvestPage>(() => (kind === "hsa" ? api.hsa(period) : api.investments(period, picked)), [kind, period, picked.join(), version])
  return { d, trouble, waiting, setPeriod, picked, setPicked }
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

export function InvestmentsPage({ version, run }: PageProps) {
  const { d, trouble, waiting, setPeriod, picked, setPicked } = useInvest("investments", version)
  if (!d) return waiting
  const history = d.chart.length > 1
  const cost = costBasis(d.holdings)
  const all = d.accounts.map((a) => a.id)
  const counted = picked.length ? picked : all
  // Every account ticked is the same as none picked; the last one can't be unticked.
  const pick = (ids: string[]) => setPicked(ids.length === all.length ? [] : ids)
  const cash = d.empty ? 0 : d.accounts.reduce((s, a) => s + (a.cash_cents ?? 0), 0)
  return (
    <>
      <PageHead title="Investments">
        <Tabs page="investments" />
      </PageHead>
      {trouble}
      {d.empty ? (
        <>
        <div className="card empty">No investment accounts yet. <a href="/settings/connections">Connect a brokerage</a> or <a href="#/accounts?add=1">add one by hand</a></div>
        <ContributionsCard kind="k401" version={version} run={run} />
        <ContributionsCard kind="ira" version={version} run={run} />
        </>
      ) : (
        <>
          <div className="kpis">
            <Stat label="Value" value={money(d.perf!.end_value_cents)} />
            <Stat label="Change" rate={history && d.perf!.start_value_cents > 0 ? d.perf!.change_cents / d.perf!.start_value_cents : null} value={history ? signed(d.perf!.change_cents) : "—"} tone={!history ? undefined : d.perf!.change_cents >= 0 ? "good" : "bad"} sub={!history ? "Not enough history yet" : periodPhrase(d.period.key, d.perf!.start, d.perf!.finish)} />
            <Stat label="Market gain" rate={history ? d.perf!.return_rate : null} value={history ? signed(d.perf!.gain_cents) : "—"} tone={!history ? undefined : d.perf!.gain_cents >= 0 ? "good" : "bad"} sub={!history ? "Not enough history yet" : periodPhrase(d.period.key, d.perf!.start, d.perf!.finish)} />
            <Stat label="Gain on cost" rate={cost && cost.cost_cents > 0 ? cost.gain_cents / cost.cost_cents : null} value={cost ? signed(cost.gain_cents) : "—"} tone={!cost ? undefined : cost.gain_cents >= 0 ? "good" : "bad"} sub={cost ? <span title={`On ${money(cost.cost_cents)} cost basis${cost.missing ? `; ${cost.missing} holdings have no cost basis and are left out` : ""}`}>Since you bought them</span> : "No cost basis reported"} />
          </div>
          <div className="row">
            <div className="acct-chart" style={{ flex: "2 1 520px", minWidth: 0, display: "flex", flexDirection: "column" }}>
              <Perf d={d} label={picked.length === 0 ? "All investments" : picked.length === 1 ? d.accounts.find((a) => a.id === picked[0])?.name ?? "Account" : `${picked.length} accounts`} picker={<PeriodPicker value={d.period.key} onChange={setPeriod} />} />
            </div>
            <Card title="Accounts" className="card acct-side" style={{ flex: "1 1 320px" }}>
              <div className="acct-scroll">
              <ul className="rec-list">
                <li className={`rec acct-pick ${!picked.length ? "on" : ""}`}>
                  <button className="grow link-btn" aria-pressed={!picked.length} onClick={() => setPicked([])}>
                    <div className="t">All accounts</div>
                    {cash > 0 && <div className="s">{money(cash)} not invested</div>}
                  </button>
                </li>
                {d.accounts.map((a) => (
                  <li key={a.id} className={`rec acct-pick ${picked.includes(a.id) ? "on" : ""}`}>
                    <label className="acct-tick">
                      <input type="checkbox" aria-label={`Include ${a.name}`} checked={counted.includes(a.id)} disabled={counted.length === 1 && counted[0] === a.id} onChange={(e) => pick(e.target.checked ? all.filter((id) => id === a.id || counted.includes(id)) : counted.filter((id) => id !== a.id))} />
                    </label>
                    <button className="grow link-btn" title={`Show only ${a.name}`} aria-pressed={picked.length === 1 && picked[0] === a.id} onClick={() => setPicked(all.length > 1 ? [a.id] : [])}>
                      <div className="t">{a.name}</div>
                      <div className="s">
                        {a.institution} · {a.type_label}
                      </div>
                      {!!a.cash_cents && <div className="s">{money(a.cash_cents)} not invested</div>}
                    </button>
                    <div style={{ textAlign: "right" }}>
                      <div className="num">{a.value_cents != null ? money(a.value_cents) : "—"}</div>
                      {a.gain_cents != null && (
                        <div className={`num ${a.gain_cents >= 0 ? "good" : "bad"}`} style={{ fontSize: 12 }}>
                          {signed(a.gain_cents)}
                          {a.return_rate != null && ` · ${pct(a.return_rate)}`}
                        </div>
                      )}
                    </div>
                  </li>
                ))}
              </ul>
              </div>
            </Card>
          </div>
          <ContributionsCard kind="k401" version={version} run={run} />
        <ContributionsCard kind="ira" version={version} run={run} />
          <Rebalance key={d.selected?.join() ?? "all"} d={d} run={run} />
          <Holdings d={d} />
        </>
      )}
    </>
  )
}

export function HsaPage({ version, run }: PageProps) {
  const { d, trouble, waiting, setPeriod } = useInvest("hsa", version)
  if (!d) return waiting
  const h = d.hsa
  return (
    <>
      <PageHead title="HSA">
        <Tabs page="hsa" />
      </PageHead>
      {trouble}
      {d.empty || !h ? (
        <>
        <div className="card empty">No HSA account yet. <a href="/settings/connections">Connect one</a>, or <a href="#/accounts?add=1">add it by hand</a> (type “HSA”)</div>
        <ContributionsCard kind="hsa" version={version} run={run} />
        </>
      ) : (
        <>
          <div className="kpis">
            <Stat label="Balance" value={money(h.total_cents)} sub={d.holdings.length ? `${money(h.invested_cents)} invested · ${money(h.cash_cents)} cash` : undefined} />
            <Stat label={`${h.year} contributions`} value={money(h.contributed_cents)} tone="good" sub={h.at_least ? "Some of the year is missing" : undefined} />
            <Stat label={`${h.year} withdrawals`} value={money(h.withdrawals_ytd_cents)} />
            <Stat label="Market gain" rate={d.chart.length > 1 ? d.perf!.return_rate : null} value={d.chart.length > 1 ? signed(d.perf!.gain_cents) : "—"} tone={d.chart.length < 2 ? undefined : d.perf!.gain_cents >= 0 ? "good" : "bad"} sub={d.chart.length < 2 ? "Not enough history yet" : periodPhrase(d.period.key, d.perf!.start, d.perf!.finish)} />
          </div>
          <Perf d={d} label="HSA value" picker={<PeriodPicker value={d.period.key} onChange={setPeriod} />} />
          <ContributionsCard kind="hsa" version={version} run={run} />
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
  return `paid off in ${span}, ${money(p.interest_cents)} more in interest`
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
  const { d, trouble, waiting } = useLoad<LoansPage>(() => api.loans(), [version])
  const [period, setPeriod] = useState("ALL")
  if (!d) return waiting
  return (
    <>
      <PageHead title="Loans">
        <Tabs page="loans" />
      </PageHead>
      {trouble}
      {d.loans.length === 0 ? (
        <div className="card empty">No loans yet. <a href="/settings/connections">Connect your servicer</a>, or <a href="#/accounts?add=1">add the loan by hand</a> (type “Loan”)</div>
      ) : (
        <>
          <div className="kpis">
            <Stat label="Owed" value={money(d.owed_cents)} sub={`${d.loans.length} loan${d.loans.length === 1 ? "" : "s"}`} />
            <Stat label="Paid, last 12 months" value={money(d.paid_12_cents)} tone="good" />
            <Stat label="Paid, all time" value={money(d.paid_total_cents)} />
          </div>
          <div className="row">
            <Card title="Amount owed" style={{ flex: "2 1 480px" }} head={<>{d.owed_series.length > 1 && <PeriodPicker value={period} onChange={setPeriod} />}</>}>
              {d.owed_series.length < 2 ? (
                <div className="empty">Not enough balance history yet</div>
              ) : withinPeriod(d.owed_series, period).length < 2 ? (
                <div className="empty">Not enough balances in this period. Try a wider one.</div>
              ) : (
                <AreaChart points={withinPeriod(d.owed_series, period)} label="Amount owed over time" />
              )}
            </Card>
            <Card title="Payments by month" style={{ flex: "1 1 320px" }}>
              {d.payments.some((p) => p[1] > 0) && <MonthBars points={d.payments} label="Loan payments by month" color="var(--good)" />}
              <p className="note">
                {d.source === "loan" ? "From the loan accounts' own transactions" : d.source === "category" ? "From payments to your loan servicer" : "No payments found yet"}
              </p>
            </Card>
          </div>
          <FoldCard id="iv-loans" title="Loans">
            <ul className="rec-list">
              {d.loans.map((l) => (
                <li key={l.id} className="rec">
                  <a className="grow" href={`#/accounts/${l.id}`}>
                    <div className="t">{l.name}</div>
                    <div className="s">
                      {l.institution}
                      {l.updated_on && ` · Updated ${within(shortDate(l.updated_on))}`}
                      {l.rate_bps != null && ` · ${l.rate_bps / 100}%`}
                      {payoffLine(l.balance_cents, l) && ` · ${cap(payoffLine(l.balance_cents, l)!)}`}
                    </div>
                  </a>
                  <div className="num amt">{l.balance_cents != null ? money(l.balance_cents) : "—"}</div>
                </li>
              ))}
            </ul>
          </FoldCard>
        </>
      )}
    </>
  )
}
