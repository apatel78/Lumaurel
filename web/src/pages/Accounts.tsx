import { useEffect, useState } from "react"
import { api, type AccountFull, type AccountPage as One, type AccountsPage as Data } from "../api"
import { dollars, longDate, money, shortDate, signed } from "../format"
import { AreaChart, Sparkline } from "../components/Charts"
import { Failed, Loading, PageHead, Stat } from "../components/Bits"
import { CategoryPill } from "../components/Transactions"
import type { PageProps } from "./types"

function AddAccount({ types, today, run, onDone }: { types: Data["types"]; today: string; run: PageProps["run"]; onDone: () => void }) {
  const [f, setF] = useState({ name: "", institution: "", account_type: "loan", balance: "", date: today })
  const set = (k: keyof typeof f) => (e: React.ChangeEvent<HTMLInputElement | HTMLSelectElement>) => setF({ ...f, [k]: e.target.value })
  return (
    <section className="card">
      <h2>Add an account by hand</h2>
      <p className="hint" style={{ marginTop: -8 }}>
        For anything SimpleFIN and Plaid can't reach (a student loan, an HSA, a car). You update its balance yourself.
      </p>
      <form
        className="form-grid"
        onSubmit={async (e) => {
          e.preventDefault()
          if (await run(api.createAccount(f))) onDone()
        }}
      >
        <label>
          Name
          <input className="input" required maxLength={80} placeholder="Direct Loan" value={f.name} onChange={set("name")} />
        </label>
        <label>
          Institution
          <input className="input" required maxLength={80} placeholder="Loan servicer" value={f.institution} onChange={set("institution")} />
        </label>
        <label>
          Type
          <select className="select" value={f.account_type} onChange={set("account_type")}>
            {types.map((t) => (
              <option key={t.key} value={t.key}>
                {t.label}
              </option>
            ))}
          </select>
        </label>
        <label>
          {f.account_type === "loan" || f.account_type === "credit_card" ? "Amount owed" : "Balance"}
          <input className="input" required inputMode="decimal" placeholder="12500" value={f.balance} onChange={set("balance")} />
        </label>
        <label>
          As of
          <input className="input" type="date" required max={today} value={f.date} onChange={set("date")} />
        </label>
        <div className="btn-row wide">
          <button className="btn-accent">Add account</button>
          <button type="button" className="btn-ghost" onClick={onDone}>
            Cancel
          </button>
        </div>
      </form>
    </section>
  )
}

function Row({ a }: { a: AccountFull }) {
  return (
    <li className="rec">
      <a className="grow acct-link" href={`#/accounts/${a.id}`}>
        <div className="t">
          {a.name} {a.is_manual && <span className="pending-tag">Manual</span>} {a.stale && <span className="pending-tag warn-tag">No new data in 3+ days</span>}
        </div>
        <div className="s">
          {a.institution || "—"} · {a.type_label}
          {a.balance_date && ` · as of ${longDate(a.balance_date)}`}
        </div>
      </a>
      {a.sparkline && a.sparkline.length > 1 && <Sparkline points={a.sparkline.map((v, i) => [String(i), v])} />}
      <div className="num amt">{a.balance_cents == null ? "—" : money(a.balance_cents)}</div>
    </li>
  )
}

export function AccountsPage({ version, run }: PageProps) {
  const [d, setD] = useState<Data | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [adding, setAdding] = useState(false)
  const [showHidden, setShowHidden] = useState(false)
  useEffect(() => {
    api.accounts().then(setD, (e: Error) => setError(e.message))
  }, [version])
  if (error) return <Failed error={error} />
  if (!d) return <Loading />
  const total = (keys: string[]) => d.groups.filter((g) => keys.includes(g.key)).reduce((s, g) => s + g.total_cents, 0)
  const assets = total(["cash", "investments", "hsa", "other"])
  const owed = total(["credit", "loans"])
  return (
    <>
      <PageHead title="Accounts" sub={`Synced ${d.last_sync_label}`}>
        <a className="btn-outline" href="/settings/connections">
          Connections
        </a>
        <button className="btn-accent" onClick={() => setAdding((a) => !a)}>
          Add manual account
        </button>
      </PageHead>
      <div className="kpis">
        <Stat label="Net worth" value={dollars(assets - owed)} />
        <Stat label="Assets" value={dollars(assets)} tone="good" />
        <Stat label="Owed" value={dollars(owed)} sub="cards and loans" />
        <Stat label="Accounts" value={String(d.groups.reduce((s, g) => s + g.accounts.length, 0))} sub={d.hidden.length ? `${d.hidden.length} hidden` : "none hidden"} />
      </div>
      {adding && <AddAccount types={d.types} today={d.today} run={run} onDone={() => setAdding(false)} />}
      <div className="acct-grid">
        {d.groups.map((g) => (
          <section key={g.key} className="card">
            <div className="card-head">
              <h2>{g.label}</h2>
              <span className="num" style={{ fontWeight: 600 }}>
                {dollars(g.total_cents)}
                {g.key === "credit" || g.key === "loans" ? " owed" : ""}
              </span>
            </div>
            <ul className="rec-list">
              {g.accounts.map((a) => (
                <Row key={a.id} a={a} />
              ))}
            </ul>
          </section>
        ))}
      </div>
      {d.hidden.length > 0 && (
        <section className="card">
          <button className="link-btn" onClick={() => setShowHidden((s) => !s)}>
            {showHidden ? "Hide" : "Show"} {d.hidden.length} hidden account{d.hidden.length === 1 ? "" : "s"}
          </button>
          {showHidden && (
            <ul className="rec-list">
              {d.hidden.map((a) => (
                <Row key={a.id} a={a} />
              ))}
            </ul>
          )}
        </section>
      )}
    </>
  )
}

export function AccountPage({ id, o, version, run }: PageProps & { id: string }) {
  const [d, setD] = useState<One | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [f, setF] = useState<{ display_name: string; account_type: string; hidden: boolean; include_in_spending: boolean } | null>(null)
  const [bal, setBal] = useState({ balance: "", date: "" })
  useEffect(() => {
    api.account(id).then(
      (x) => {
        setD(x)
        setF({ display_name: x.account.name, account_type: x.account.account_type, hidden: x.account.hidden, include_in_spending: x.account.include_in_spending })
        setBal({ balance: "", date: x.today })
      },
      (e: Error) => setError(e.message),
    )
  }, [id, version])
  if (error) return <Failed error={error} />
  if (!d || !f) return <Loading />
  const a = d.account
  const first = d.history[0]?.[1]
  const change = first != null && a.balance_cents != null ? a.balance_cents - first : null
  return (
    <>
      <PageHead title={a.name} sub={`${a.institution || "Manual"} · ${a.type_label}`} back={{ href: "#/accounts", label: "Accounts" }}>
        <a className="btn-outline" href={`#/transactions?account=${a.id}`}>
          Transactions
        </a>
      </PageHead>
      <div className="kpis">
        <Stat label={a.group === "credit" || a.group === "loans" ? "Owed" : "Balance"} value={a.balance_cents == null ? "—" : money(a.balance_cents)} sub={a.balance_date ? `as of ${longDate(a.balance_date)}` : "no balance yet"} />
        <Stat label="Change, last year" value={change == null ? "—" : signed(change, dollars)} sub={first != null ? `from ${dollars(first)}` : undefined} />
        <Stat label="Transactions" value={d.txn_count.toLocaleString()} sub={d.oldest ? `since ${longDate(d.oldest)}` : "none yet"} />
        <Stat label="Source" value={a.is_manual ? "Manual" : "Synced"} sub={a.stale ? "No new data in 3+ days" : a.is_manual ? "you enter balances" : "updates on sync"} />
      </div>
      <div className="row">
        <section className="card" style={{ flex: "2 1 520px" }}>
          <h2>Balance history</h2>
          {d.history.length > 1 ? <AreaChart points={d.history} label={`${a.name} balance history`} /> : <div className="muted">Not enough history yet. It fills in as daily syncs run.</div>}
        </section>
        <section className="card" style={{ flex: "1 1 320px" }}>
          <h2>Settings</h2>
          <form
            className="form-grid one"
            onSubmit={async (e) => {
              e.preventDefault()
              await run(api.updateAccount(a.id, f))
            }}
          >
            <label>
              Name
              <input className="input" maxLength={80} value={f.display_name} placeholder={a.source_name} onChange={(e) => setF({ ...f, display_name: e.target.value })} />
            </label>
            <label>
              Type
              <select className="select" value={f.account_type} onChange={(e) => setF({ ...f, account_type: e.target.value })}>
                {d.types.map((t) => (
                  <option key={t.key} value={t.key}>
                    {t.label}
                  </option>
                ))}
              </select>
            </label>
            <label className="check">
              <input type="checkbox" checked={f.include_in_spending} onChange={(e) => setF({ ...f, include_in_spending: e.target.checked })} />
              Count its purchases as spending
            </label>
            <label className="check">
              <input type="checkbox" checked={f.hidden} onChange={(e) => setF({ ...f, hidden: e.target.checked })} />
              Hide it (leaves totals and lists)
            </label>
            <div className="btn-row">
              <button className="btn-accent">Save</button>
            </div>
          </form>
          {a.is_manual && (
            <form
              className="form-grid one"
              style={{ borderTop: "1px solid var(--line-soft)", paddingTop: 14 }}
              onSubmit={async (e) => {
                e.preventDefault()
                if (await run(api.recordBalance(a.id, bal.balance, bal.date))) setBal({ ...bal, balance: "" })
              }}
            >
              <label>
                New balance
                <span className="input-group">
                  <input className="input" required inputMode="decimal" placeholder="12500" value={bal.balance} onChange={(e) => setBal({ ...bal, balance: e.target.value })} />
                  <input className="input" type="date" required max={d.today} value={bal.date} aria-label="As of" onChange={(e) => setBal({ ...bal, date: e.target.value })} />
                </span>
              </label>
              <div className="btn-row">
                <button className="btn-outline">Record balance</button>
              </div>
            </form>
          )}
        </section>
      </div>
      <section className="tx-card">
        <div className="tx-head">
          <h2>Recent transactions</h2>
        </div>
        <table className="tx">
          <tbody>
            {d.recent.map((t) => (
              <tr key={t.id}>
                <td className="muted" style={{ width: 80 }}>
                  {shortDate(t.date)}
                </td>
                <td>
                  <div className="merchant">{t.title}</div>
                  <div className="raw">{t.description}</div>
                </td>
                <td style={{ width: 200 }}>
                  <CategoryPill t={t} cats={o.categories} />
                </td>
                <td className={`r num ${t.amount_cents > 0 ? "good" : ""}`} style={{ width: 130 }}>
                  {signed(t.amount_cents, money)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {d.recent.length === 0 && <div className="empty">No transactions in this account.</div>}
      </section>
    </>
  )
}
