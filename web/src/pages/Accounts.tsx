import { useEffect, useState, type ReactNode } from "react"
import { api, type AccountFull, type AccountPage as One, type AccountsPage as Data, type LoanTerms, type Apy } from "../api"
import { dollars, longDate, money, shortDate, signed, toInput } from "../format"
import { AreaChart, Sparkline } from "../components/Charts"
import { Chips, Failed, Loading, PageHead, Stat, useReturnFocus } from "../components/Bits"
import { CategoryPill } from "../components/Transactions"
import { RowPanel } from "../components/TxnPanel"
import { Holdings, payoffLine } from "./Investments"
import { confirmDialog } from "../confirm"
import type { PageProps } from "./types"

function AddAccount({ types, today, run, onDone }: { types: Data["types"]; today: string; run: PageProps["run"]; onDone: () => void }) {
  useReturnFocus()
  const [f, setF] = useState({ name: "", institution: "", account_type: "", balance: "", date: today })
  const set = (k: keyof typeof f) => (e: React.ChangeEvent<HTMLInputElement | HTMLSelectElement>) => setF({ ...f, [k]: e.target.value })
  return (
    <section className="card">
      <h2>Add an account by hand</h2>
      <p className="hint" style={{ marginTop: -8 }}>
        For anything SimpleFIN and Plaid can't reach (a student loan, an HSA, a car). You update its balance yourself.
      </p>
      <form
        className="form-grid"
        onKeyDown={(e) => e.key === "Escape" && onDone()}
        onSubmit={async (e) => {
          e.preventDefault()
          if (await run(api.createAccount(f))) onDone()
        }}
      >
        <label>
          Name
          <input className="input" autoFocus required maxLength={80} placeholder="Direct Loan" value={f.name} onChange={set("name")} />
        </label>
        <label>
          Institution
          <input className="input" required maxLength={80} placeholder="Loan servicer" value={f.institution} onChange={set("institution")} />
        </label>
        <div className="field-block wide">
          <span>Type</span>
          <Chips label="Account type" value={f.account_type} options={types} onChange={(k) => setF({ ...f, account_type: k })} />
        </div>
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

type Draft = { id: string; name: string; source_name: string; institution: string | null; account_type: string; hidden: boolean; wasHidden?: boolean }

/** Edit mode: rename, change type (which moves the account to that type's group), reorder and hide, then save once. */
function EditAccounts({ d, run, onDone }: { d: Data; run: PageProps["run"]; onDone: () => void }) {
  useReturnFocus()
  const groupOf: Record<string, string> = Object.fromEntries(d.types.map((t) => [t.key, t.group]))
  const groups = d.types.reduce<{ key: string; label: string }[]>((gs, t) => (gs.some((g) => g.key === t.group) ? gs : [...gs, { key: t.group, label: t.group_label }]), [])
  const [rows, setRows] = useState<Draft[]>(() =>
    [
      ...d.groups.flatMap((g) => g.accounts.map((a) => ({ id: a.id, name: a.name, source_name: a.source_name, institution: a.institution, account_type: a.account_type, hidden: false }))),
      ...d.hidden.map((a) => ({ id: a.id, name: a.name, source_name: a.source_name, institution: a.institution, account_type: a.account_type, hidden: true, wasHidden: true })),
    ],
  )
  const [saving, setSaving] = useState(false)
  const inGroup = (g: string) => rows.filter((r) => groupOf[r.account_type] === g)
  const update = (id: string, patch: Partial<Draft>) => setRows((rs) => rs.map((r) => (r.id === id ? { ...r, ...patch } : r)))
  // A new type puts the account at the end of its new group.
  const setType = (id: string, account_type: string) =>
    setRows((rs) => {
      const r = rs.find((x) => x.id === id)!
      if (groupOf[r.account_type] === groupOf[account_type]) return rs.map((x) => (x.id === id ? { ...x, account_type } : x))
      return [...rs.filter((x) => x.id !== id), { ...r, account_type }]
    })
  // Swap with the neighbour in the same group.
  const move = (id: string, by: -1 | 1) =>
    setRows((rs) => {
      const r = rs.find((x) => x.id === id)!
      const same = rs.filter((x) => groupOf[x.account_type] === groupOf[r.account_type])
      const other = same[same.indexOf(r) + by]
      if (!other) return rs
      const next = [...rs]
      next[rs.indexOf(r)] = other
      next[rs.indexOf(other)] = r
      return next
    })
  const save = async () => {
    setSaving(true)
    const ordered = groups.flatMap((g) => inGroup(g.key)).map((r) => ({ id: r.id, name: r.name, account_type: r.account_type, hidden: r.hidden }))
    const ok = await run(api.arrangeAccounts(ordered))
    setSaving(false)
    if (ok) onDone()
  }
  return (
    <div style={{ display: "contents" }} onKeyDown={(e) => e.key === "Escape" && onDone()}>
      <p className="hint">
        Rename accounts, change a type to move an account to another group, use the arrows to reorder within a group, and Hide an account to leave it out of every total. A blank name uses the
        institution's own name. Hidden accounts are listed too: press Show to bring one back.
      </p>
      <div className="acct-grid">
        {groups.map((g) => {
          const list = inGroup(g.key)
          if (!list.length) return null
          return (
            <section key={g.key} className="card">
              <div className="card-head">
                <h2>{g.label}</h2>
              </div>
              <ul className="rec-list">
                {list.map((r, i) => {
                  const label = r.name || r.source_name
                  return (
                    <li key={r.id} className={`rec edit-rec${r.hidden ? " edit-hidden" : ""}`}>
                      <div className="grow edit-fields">
                        <input className="input" maxLength={80} value={r.name} placeholder={r.source_name} aria-label={`Name for ${r.source_name}`} onChange={(e) => update(r.id, { name: e.target.value })} />
                        <select className="select" value={r.account_type} aria-label={`Type of ${label}`} onChange={(e) => setType(r.id, e.target.value)}>
                          {d.types.map((t) => (
                            <option key={t.key} value={t.key}>
                              {t.label}
                            </option>
                          ))}
                        </select>
                        <div className="s">
                          {r.institution || "—"}
                          {r.hidden && (r.wasHidden ? " · Hidden, left out of all totals" : " · Will be hidden and left out of all totals")}
                        </div>
                      </div>
                      <button type="button" className="btn-ghost" aria-pressed={r.hidden} aria-label={`${r.hidden ? (r.wasHidden ? "Show" : "Keep") : "Hide"} ${label}`} onClick={() => update(r.id, { hidden: !r.hidden })}>
                        {r.hidden ? (r.wasHidden ? "Show" : "Keep") : "Hide"}
                      </button>
                      <div className="edit-moves">
                        <button type="button" className="icon-btn" disabled={i === 0} aria-label={`Move ${label} up`} onClick={() => move(r.id, -1)}>
                          ↑
                        </button>
                        <button type="button" className="icon-btn" disabled={i === list.length - 1} aria-label={`Move ${label} down`} onClick={() => move(r.id, 1)}>
                          ↓
                        </button>
                      </div>
                    </li>
                  )
                })}
              </ul>
            </section>
          )
        })}
      </div>
      <div className="btn-row save-bar">
        <button className="btn-accent" disabled={saving} onClick={save}>
          {saving ? "Saving…" : "Save"}
        </button>
        <button type="button" className="btn-ghost" disabled={saving} onClick={onDone}>
          Cancel
        </button>
      </div>
    </div>
  )
}

function Row({ a, action }: { a: AccountFull; action?: ReactNode }) {
  return (
    <li className="rec">
      <a className="grow acct-link" href={`#/accounts/${a.id}`}>
        <div className="t">
          {a.name} {a.is_manual && <span className="pending-tag">Manual</span>} {a.stale && <span className="pending-tag warn-tag">No new data in 3+ days</span>}
        </div>
        <div className="s">
          {a.institution || "—"} · {a.type_label}
          {a.apy && ` · ${a.apy.percent.toFixed(2)}% APY${a.apy.source === "estimated" ? " (est.)" : ""}`}
          {a.balance_date && ` · As of ${longDate(a.balance_date)}`}
        </div>
      </a>
      {a.sparkline && a.sparkline.length > 1 && <Sparkline points={a.sparkline.map((v, i) => [String(i), v])} />}
      <div className="num amt">{a.balance_cents == null ? "—" : money(a.balance_cents)}</div>
      {action}
    </li>
  )
}

export function AccountsPage({ version, run }: PageProps) {
  const [d, setD] = useState<Data | null>(null)
  const [error, setError] = useState<string | null>(null)
  // "Add account" on the Get started card lands with the form already open.
  const [adding, setAdding] = useState(() => location.hash.includes("add=1"))
  const [showHidden, setShowHidden] = useState(false)
  const [editing, setEditing] = useState(false)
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
        {!editing && d.groups.length > 0 && (
          <button
            className="btn-outline"
            onClick={() => {
              setAdding(false)
              setEditing(true)
            }}
          >
            Edit
          </button>
        )}
        <button className="btn-accent" onClick={() => setAdding((a) => !a)}>
          Add manual account
        </button>
      </PageHead>
      {adding && <AddAccount types={d.types} today={d.today} run={run} onDone={() => setAdding(false)} />}
      <div className="kpis">
        <Stat label="Net worth" value={dollars(assets - owed)} />
        <Stat label="Assets" value={dollars(assets)} tone="good" />
        <Stat label="Owed" value={dollars(owed)} sub="cards and loans" />
        <Stat label="Accounts" value={String(d.groups.reduce((s, g) => s + g.accounts.length, 0))} sub={d.hidden.length ? `${d.hidden.length} hidden` : "none hidden"} />
      </div>
      {editing && <EditAccounts d={d} run={run} onDone={() => setEditing(false)} />}
      <div className="acct-columns" hidden={editing}>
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
      {!editing && d.duplicates.length > 0 && (
        <section className="card">
          <h2>Seen through two sources</h2>
          <p className="hint" style={{ marginTop: -8 }}>
            These accounts arrive through more than one source. Each is counted once, using the copy with more data; the other copy is left out of every total.
          </p>
          <ul className="rec-list">
            {d.duplicates.map((x) => (
              <li key={x.id} className="rec">
                <div className="grow">
                  <div className="t">{x.kept.name}</div>
                  <div className="s">
                    Counting the {x.kept.source} copy. Also from {x.source} as “{x.name}”{x.balance_cents == null ? "" : ` (${money(x.balance_cents)})`}, not counted.
                  </div>
                </div>
                <div className="btn-row">
                  <button className="btn-ghost" onClick={() => run(api.useThisCopy(x.id))}>
                    Count the {x.source} copy instead
                  </button>
                  <button className="btn-ghost" onClick={() => run(api.notADuplicate(x.id))}>
                    Not a duplicate
                  </button>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}
      {!editing && d.hidden.length > 0 && (
        <section className="card">
          <button className="link-btn" onClick={() => setShowHidden((s) => !s)}>
            {showHidden ? "Hide" : "Show"} {d.hidden.length} hidden account{d.hidden.length === 1 ? "" : "s"}
          </button>
          {showHidden && (
            <ul className="rec-list">
              <li className="hint">Hidden accounts don't count toward net worth, spending, income, investments or any other total</li>
              {d.hidden.map((a) => (
                <Row
                  key={a.id}
                  a={a}
                  action={
                    <button type="button" className="btn-ghost" aria-label={`Show ${a.name}`} onClick={() => run(api.showAccount(a.id))}>
                      Show
                    </button>
                  }
                />
              ))}
            </ul>
          )}
        </section>
      )}
    </>
  )
}

function LoanTermsCard({ id, balance, terms, run }: { id: string; balance: number | null; terms: LoanTerms; run: PageProps["run"] }) {
  const [rate, setRate] = useState(terms.rate_bps == null ? "" : String(terms.rate_bps / 100))
  const [payment, setPayment] = useState(toInput(terms.payment_cents))
  const line = payoffLine(balance, terms)
  return (
    <section className="card">
      <h2>Payoff</h2>
      <p className="muted" style={{ margin: 0 }}>
        {!line ? "Add the interest rate to see when it's paid off" : line.startsWith("paid") ? `At this pace it's ${line}` : "At this pace " + line}
      </p>
      <form
        className="inline-form"
        onSubmit={async (e) => {
          e.preventDefault()
          await run(api.saveLoanTerms(id, rate, payment))
        }}
      >
        <label>
          Rate %
          <input className="input" inputMode="decimal" placeholder="6.5" value={rate} onChange={(e) => setRate(e.target.value)} />
        </label>
        <label>
          Monthly payment
          <input className="input" inputMode="decimal" placeholder={terms.average_payment_cents ? toInput(terms.average_payment_cents) : "350"} value={payment} onChange={(e) => setPayment(e.target.value)} />
        </label>
        <button className="btn-outline">Save</button>
      </form>
    </section>
  )
}

function ApyCard({ id, apy, run }: { id: string; apy: Apy | null; run: PageProps["run"] }) {
  const [rate, setRate] = useState(apy?.source === "yours" ? String(apy.percent) : "")
  return (
    <section className="card">
      <h2>APY</h2>
      <p className="muted" style={{ margin: 0 }}>
        {apy ? `${apy.percent.toFixed(2)}% APY · ${apy.note}` : "Banks don't send the rate. Type it in, or put it in the account name, like “3.80% APY”"}
      </p>
      <form
        className="inline-form"
        onSubmit={async (e) => {
          e.preventDefault()
          await run(api.saveApy(id, rate))
        }}
      >
        <label>
          APY %
          <input className="input" inputMode="decimal" placeholder="3.8" value={rate} onChange={(e) => setRate(e.target.value)} />
        </label>
        <button className="btn-outline">Save</button>
      </form>
    </section>
  )
}

export function AccountPage({ id, o, version, run }: PageProps & { id: string }) {
  const [d, setD] = useState<One | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [f, setF] = useState<{ display_name: string; account_type: string; hidden: boolean; include_in_spending: boolean } | null>(null)
  const [bal, setBal] = useState({ balance: "", date: "" })
  const [openId, setOpenId] = useState<string | null>(null)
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
  // One day of history can't say anything about change.
  const change = d.history.length > 1 && first != null && a.balance_cents != null ? a.balance_cents - first : null
  return (
    <>
      <PageHead title={a.name} sub={`${a.institution || "Manual"} · ${a.type_label}`} back={{ href: "#/accounts", label: "Accounts" }}>
        {a.is_manual && (
          <a className="btn-accent" href={`/settings/import?account=${a.id}`}>
            Import CSV
          </a>
        )}
        <a className="btn-outline" href={`#/transactions?account=${a.id}`}>
          Transactions
        </a>
      </PageHead>
      <div className="kpis">
        <Stat label={a.group === "credit" || a.group === "loans" ? "Owed" : "Balance"} value={a.balance_cents == null ? "—" : money(a.balance_cents)} sub={a.balance_date ? `as of ${longDate(a.balance_date)}` : "no balance yet"} />
        <Stat label="Change, last year" value={change == null ? "—" : signed(change, dollars)} sub={change != null ? `from ${dollars(first)}` : "Not enough history yet"} />
        <Stat label="Transactions" value={d.txn_count.toLocaleString()} sub={d.oldest ? `since ${longDate(d.oldest)}` : "none yet"} />
        <Stat label="Source" value={a.is_manual ? "Manual" : "Synced"} sub={a.stale ? "No new data in 3+ days" : a.is_manual ? "you enter balances" : "updates on sync"} />
      </div>
      <div className="row">
        <section className="card" style={{ flex: "2 1 520px" }}>
          <h2>Balance history</h2>
          {d.history.length > 1 ? <AreaChart points={d.history} label={`${a.name} balance history`} /> : <div className="empty">Not enough history yet. {a.is_manual ? "It grows as you add balances" : "It fills in as daily syncs run"}</div>}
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
            {a.duplicate_of ? (
              <p className="hint">This is a second copy of another account (it arrives through two sources), so it stays hidden and isn't counted. Change that on the Accounts page.</p>
            ) : (
              <label className="check">
                <input type="checkbox" checked={f.hidden} onChange={(e) => setF({ ...f, hidden: e.target.checked })} />
                Hide it (leaves totals and lists)
              </label>
            )}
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
          {a.is_manual && (
            <div className="btn-row">
              <button
                type="button"
                className="btn-ghost bad"
                onClick={async () => {
                  const history = d.txn_count ? ` Its ${d.txn_count.toLocaleString()} transaction${d.txn_count === 1 ? "" : "s"} and balance history go with it` : " Its balance history goes with it"
                  if (await confirmDialog(`Delete ${a.name} for good?${history}`, { confirm: "Delete" })) if (await run(api.deleteAccount(a.id))) location.hash = "#/accounts"
                }}
              >
                Delete account
              </button>
            </div>
          )}
        </section>
      </div>
      {a.account_type === "hysa" && <ApyCard key={`${a.id}-${d.apy?.percent}-${d.apy?.source}`} id={a.id} apy={d.apy ?? null} run={run} />}
      {d.loan && <LoanTermsCard key={`${a.id}-${d.loan.rate_bps}-${d.loan.payment_cents}`} id={a.id} balance={a.balance_cents} terms={d.loan} run={run} />}
      {!!d.holdings?.length && <Holdings d={{ holdings: d.holdings }} period={false} />}
      <section className="tx-card">
        <div className="tx-head">
          <h2>Recent transactions</h2>
        </div>
        <table className="tx tx-mini">
          <tbody>
            {d.recent.map((t) => (
              <tr key={t.id} onClick={() => setOpenId(t.id)}>
                <td className="muted" style={{ width: 80 }}>
                  {shortDate(t.date)}
                </td>
                <td>
                  <div className="merchant">
                    <button className="link-btn">{t.title}</button>
                  </div>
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
        {d.recent.length === 0 && (
          <div className="empty">
            No transactions in this account{a.is_manual && <>. <a href="/settings/import">Import a CSV file</a></>}
          </div>
        )}
      </section>
      {d.recent.some((t) => t.id === openId) && <RowPanel t={d.recent.find((t) => t.id === openId)!} categories={o.categories} run={run} onClose={() => setOpenId(null)} />}
    </>
  )
}
