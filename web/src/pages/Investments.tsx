import { useEffect, useState } from "react"
import { api, type InvestPage, type LoanTerms, type LoansPage } from "../api"
import { ALLOCATION_COLORS, cap, costBasis, payoff, dollars, longDate, money, pct, percents, securityTypeLabel, signed, price, shares } from "../format"
import { AreaChart } from "../components/Charts"
import { Failed, Loading, MonthBars, PageHead, PERIODS, Stat } from "../components/Bits"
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

export function Holdings({ d, period = true }: { d: Pick<InvestPage, "holdings" | "without_holdings">; period?: boolean }) {
  const total = d.holdings.reduce((s, h) => s + h.value_cents, 0) || 1
  const byType = new Map<string, number>()
  for (const h of d.holdings) byType.set(h.type, (byType.get(h.type) ?? 0) + h.value_cents)
  const types = [...byType.entries()].sort((a, b) => b[1] - a[1])
  const slices = percents(types.map(([, v]) => v / total))
  return (
    <section className="tx-card">
      <div className="tx-head">
        <h2>Holdings</h2>
        <div className="alloc" style={{ width: 320, maxWidth: "100%", display: types.length ? undefined : "none" }} role="img" aria-label={`Allocation: ${types.map(([t], i) => `${securityTypeLabel(t)} ${slices[i]}%`).join(", ")}`}>
          {types.map(([t, v], i) => (
            <div key={t} title={securityTypeLabel(t)} style={{ flex: `${v / total} 1 0`, background: ALLOCATION_COLORS[i % ALLOCATION_COLORS.length] }}>
              {v / total > 0.12 ? `${slices[i]}%` : ""}
            </div>
          ))}
        </div>
      </div>
      {types.length > 1 && (
        <ul className="alloc-key">
          {types.map(([t], i) => (
            <li key={t}>
              <span className="sw" style={{ background: ALLOCATION_COLORS[i % ALLOCATION_COLORS.length] }} />
              {securityTypeLabel(t)} <span className="muted num">{slices[i]}%</span>
            </li>
          ))}
        </ul>
      )}
      <div className="tx-scroll">
        <table className="tx tx-hold">
          <thead>
            <tr>
              <th>Holding</th>
              <th>Type</th>
              <th className="r">Shares</th>
              <th className="r">Price</th>
              <th className="r">Value</th>
              <th className="r">Gain vs cost</th>
              {period && <th className="r">This period</th>}
            </tr>
          </thead>
          <tbody>
            {d.holdings.map((h) => (
              <tr key={`${h.id}-${h.accounts.join()}`}>
                <td>
                  <div className="merchant">
                    {h.symbol && <span className="ticker">{h.symbol}</span>} {h.name}
                  </div>
                  <div className="raw">{h.accounts.join(", ")}</div>
                </td>
                <td className="muted">{securityTypeLabel(h.type)}</td>
                <td className="r num muted">{shares(Number(h.quantity))}</td>
                <td className="r num muted">{unitPrice(h) != null ? price(unitPrice(h)!) : "—"}</td>
                <td className="r num">{money(h.value_cents)}</td>
                <td className={`r num ${h.gain_cents == null ? "muted" : h.gain_cents >= 0 ? "good" : "bad"}`}>{h.gain_cents == null ? "—" : signed(h.gain_cents, dollars)}</td>
{period && (
                                <td className={`r num ${h.period_change_cents == null ? "muted" : h.period_change_cents >= 0 ? "good" : "bad"}`}>
                  {h.period_change_cents == null ? "—" : signed(h.period_change_cents, dollars)}
                </td>
                )}
              </tr>
            ))}
          </tbody>
        </table>
        {d.holdings.length === 0 && <div className="empty">No holdings reported for these accounts</div>}
      </div>
      {!!d.without_holdings?.length && <div className="tx-foot">No holdings detail from: {d.without_holdings.join(", ")}. Their balances still count.</div>}
    </section>
  )
}

function Perf({ d, label }: { d: InvestPage; label: string }) {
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

export function InvestmentsPage({ version }: PageProps) {
  const { d, error, setPeriod, account, setAccount } = useInvest("investments", version)
  if (error) return <Failed error={error} />
  if (!d) return <Loading />
  const history = d.chart.length > 1
  const cost = costBasis(d.holdings)
  return (
    <>
      <PageHead title="Investments">
        <Tabs page="investments" />
        {!d.empty && <PeriodPicker value={d.period.key} onChange={setPeriod} />}
      </PageHead>
      {d.empty ? (
        <div className="card empty">No investment accounts yet. <a href="/settings/connections">Connect a brokerage</a> or <a href="#/accounts?add=1">add one by hand</a></div>
      ) : (
        <>
          <div className="kpis">
            <Stat label="Value" value={dollars(d.perf!.end_value_cents)} sub={`from ${dollars(d.perf!.start_value_cents)}`} />
            <Stat label="Market gain" value={history ? signed(d.perf!.gain_cents, dollars) : "—"} tone={!history ? undefined : d.perf!.gain_cents >= 0 ? "good" : "bad"} sub={!history ? "Not enough history yet" : d.perf!.return_rate != null ? `${pct(d.perf!.return_rate)} return` : "return unknown"} />
            <Stat label="You added" value={history ? signed(d.perf!.contributions_cents, dollars) : "—"} sub="deposits minus withdrawals" />
            {cost && <Stat label="Gain on cost" value={signed(cost.gain_cents, dollars)} tone={cost.gain_cents >= 0 ? "good" : "bad"} sub={`cost basis ${dollars(cost.cost_cents)}${cost.missing ? ` · ${cost.missing} without one` : ""}`} />}
            <Stat label="Total change" value={history ? signed(d.perf!.change_cents, dollars) : "—"} tone={!history ? undefined : d.perf!.change_cents >= 0 ? "good" : "bad"} sub={`over ${d.period.key === "ALL" ? "all time" : d.period.key}`} />
          </div>
          <div className="row">
            <div className="acct-chart" style={{ flex: "2 1 520px", minWidth: 0, display: "flex", flexDirection: "column" }}>
              <Perf d={d} label={account ? d.accounts.find((a) => a.id === account)?.name ?? "Account" : "All investments"} />
            </div>
            <section className="card acct-side" style={{ flex: "1 1 320px" }}>
              <h2>Accounts</h2>
              <div className="acct-scroll">
              <ul className="rec-list">
                <li className={`rec acct-pick ${!account ? "on" : ""}`}>
                  <button className="grow link-btn" aria-pressed={!account} onClick={() => setAccount(undefined)}>
                    <div className="t">All accounts</div>
                  </button>
                </li>
                {d.accounts.map((a) => (
                  <li key={a.id} className={`rec acct-pick ${account === a.id ? "on" : ""}`}>
                    <button className="grow link-btn" aria-pressed={account === a.id} onClick={() => setAccount(a.id)}>
                      <div className="t">{a.name}</div>
                      <div className="s">
                        {a.institution} · {a.type_label}
                      </div>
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
        {!d.empty && <PeriodPicker value={d.period.key} onChange={setPeriod} />}
      </PageHead>
      {d.empty || !h ? (
        <div className="card empty">No HSA account yet. <a href="/settings/connections">Connect one</a>, or <a href="#/accounts?add=1">add it by hand</a> (type “HSA”)</div>
      ) : (
        <>
          <div className="kpis">
            <Stat label="Balance" value={dollars(h.total_cents)} sub={`${dollars(h.invested_cents)} invested · ${dollars(h.cash_cents)} cash`} />
            <Stat label={`Deposits ${h.year}`} value={dollars(h.deposits_ytd_cents)} tone="good" />
            <Stat label={`Withdrawals ${h.year}`} value={dollars(h.withdrawals_ytd_cents)} />
            <Stat label="Market gain" value={d.chart.length > 1 ? signed(d.perf!.gain_cents, dollars) : "—"} tone={d.chart.length < 2 ? undefined : d.perf!.gain_cents >= 0 ? "good" : "bad"} sub={d.chart.length < 2 ? "Not enough history yet" : d.perf!.return_rate != null ? pct(d.perf!.return_rate) : undefined} />
          </div>
          <Perf d={d} label="HSA value" />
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

export function LoansPage({ version }: PageProps) {
  const [d, setD] = useState<LoansPage | null>(null)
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
              <h2>Amount owed</h2>
              {d.owed_series.length > 1 ? <AreaChart points={d.owed_series} label="Amount owed over time" /> : <div className="empty">Not enough balance history yet</div>}
            </section>
            <section className="card" style={{ flex: "1 1 320px" }}>
              <h2>Payments by month</h2>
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
