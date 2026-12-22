import { useEffect, useState, type ReactNode } from "react"
import { api, type AccountFull, type AccountPage as One, type AccountsPage as Data, type LoanTerms, type Apy } from "../api"
import { dollars, monthTitle, longDate, money, signed, toInput, txnDate } from "../format"
import { AreaChart } from "../components/Charts"
import { Chips, Failed, Loading, MonthSwitch, PageHead, PendingTag, Stat, useReturnFocus } from "../components/Bits"
import { CategoryPill } from "../components/Transactions"
import { RowPanel } from "../components/TxnPanel"
import { Holdings, payoffLine } from "./Investments"
import { confirmDialog } from "../confirm"
import { FoldHead, useCollapsed } from "../components/Fold"
import type { PageProps } from "./types"

/** Cards in side-by-side columns whose tops line up. Each goes to the shortest column, in order. */
function Columns({ items }: { items: { key: string; weight: number; node: ReactNode }[] }) {
  const [width, setWidth] = useState(() => window.innerWidth)
  useEffect(() => {
    const on = () => setWidth(window.innerWidth)
    window.addEventListener("resize", on)
    return () => window.removeEventListener("resize", on)
  }, [])
  const n = width >= 1100 ? 2 : 1
  const cols: { height: number; items: typeof items }[] = Array.from({ length: n }, () => ({ height: 0, items: [] }))
  for (const it of items) {
    const c = cols.reduce((a, b) => (b.height < a.height ? b : a))
    c.items.push(it)
    c.height += it.weight + 3
  }
  return (
    <div className="acct-cols" style={{ gridTemplateColumns: `repeat(${n}, minmax(0, 1fr))` }}>
      {cols.map((c, i) => (
        <div key={i} className="acct-col">
          {c.items.map((it) => (
            <div key={it.key} style={{ display: "contents" }}>
              {it.node}
            </div>
          ))}
        </div>
      ))}
    </div>
  )
}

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
          Updated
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

/** What the Edit box starts with: only a rate you typed, with the worked-out one as its hint. */
const rateOf = (a: AccountFull) => {
  const typed = a.typed_rate == null ? "" : String(a.typed_rate)
  return { rate: typed, rate0: typed, auto: a.apy ? String(a.apy.percent) : undefined }
}

type Draft = { id: string; name: string; source_name: string; institution: string | null; account_type: string; hidden: boolean; wasHidden?: boolean; rate: string; rate0: string; auto?: string }

/** Edit mode: rename, change type (which moves the account to that type's group), reorder and hide, then save once. */
function EditAccounts({ d, run, onDone }: { d: Data; run: PageProps["run"]; onDone: () => void }) {
  useReturnFocus()
  const groupOf: Record<string, string> = Object.fromEntries(d.types.map((t) => [t.key, t.group]))
  // The same order as the normal view, then any group that only has hidden accounts.
  const labels = Object.fromEntries(d.types.map((t) => [t.group, t.group_label]))
  const known = d.groups.map((g) => g.key)
  const groups = [...known, ...d.types.map((t) => t.group).filter((g, i, all) => !known.includes(g) && all.indexOf(g) === i)].map((key) => ({ key, label: labels[key] ?? key }))
  const [rows, setRows] = useState<Draft[]>(() =>
    [
      ...d.groups.flatMap((g) => g.accounts.map((a) => ({ id: a.id, name: a.name, source_name: a.source_name, institution: a.institution, account_type: a.account_type, hidden: false, ...rateOf(a) }))),
      ...d.hidden.map((a) => ({ id: a.id, name: a.name, source_name: a.source_name, institution: a.institution, account_type: a.account_type, hidden: true, wasHidden: true, ...rateOf(a) })),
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
  // Drag a row by its handle and drop it on another row in the same group: it takes that row's place.
  const [drag, setDrag] = useState<{ id: string; over: string | null } | null>(null)
  const dropOn = (targetId: string) =>
    setRows((rs) => {
      const from = rs.find((x) => x.id === drag?.id)
      const to = rs.find((x) => x.id === targetId)
      if (!from || !to || from === to || groupOf[from.account_type] !== groupOf[to.account_type]) return rs
      const without = rs.filter((x) => x !== from)
      const forward = rs.indexOf(from) < rs.indexOf(to)
      without.splice(without.indexOf(to) + (forward ? 1 : 0), 0, from)
      return without
    })
  const canDrop = (targetId: string) => {
    const from = rows.find((x) => x.id === drag?.id)
    const to = rows.find((x) => x.id === targetId)
    return !!from && !!to && from !== to && groupOf[from.account_type] === groupOf[to.account_type]
  }
  const save = async () => {
    setSaving(true)
    const ordered = groups.flatMap((g) => inGroup(g.key)).map((r) => ({ id: r.id, name: r.name, account_type: r.account_type, hidden: r.hidden }))
    const ok = await run(api.arrangeAccounts(ordered))
    if (ok) {
      for (const r of rows.filter((r) => r.rate.trim() !== r.rate0.trim() && ["hysa", "loan"].includes(r.account_type))) {
        await run(api.saveApy(r.id, r.rate))
      }
    }
    setSaving(false)
    if (ok) onDone()
  }
  return (
    <div style={{ display: "contents" }} onKeyDown={(e) => e.key === "Escape" && onDone()}>
      <Columns
        items={groups
          .filter((g) => inGroup(g.key).length)
          .map((g) => {
            const list = inGroup(g.key)
            return {
              key: g.key,
              weight: list.filter((r) => !r.wasHidden).length,
              node: (
                <section className="card">
                  <div className="card-head">
                    <h2>{g.label}</h2>
                  </div>
                  <ul className="rec-list">
                    {list.map((r, i) => {
                      const label = r.name || r.source_name
                      return (
                        <li
                          key={r.id}
                          className={`rec edit-rec${r.hidden ? " edit-hidden" : ""}${drag?.id === r.id ? " dragging" : ""}${drag?.over === r.id ? " drop-here" : ""}`}
                          onDragOver={(e) => {
                            if (!canDrop(r.id)) return
                            e.preventDefault()
                            if (drag?.over !== r.id) setDrag({ id: drag!.id, over: r.id })
                          }}
                          onDrop={(e) => {
                            e.preventDefault()
                            dropOn(r.id)
                            setDrag(null)
                          }}
                        >
                          <span
                            className="drag-handle"
                            draggable
                            title="Drag to reorder"
                            aria-hidden="true"
                            onDragStart={(e) => {
                              e.dataTransfer.effectAllowed = "move"
                              e.dataTransfer.setData("text/plain", r.id)
                              const li = e.currentTarget.closest("li")
                              if (li) e.dataTransfer.setDragImage(li, 12, 12)
                              setDrag({ id: r.id, over: null })
                            }}
                            onDragEnd={() => setDrag(null)}
                          >
                            ⋮⋮
                          </span>
                          <div className="grow edit-fields">
                            <input className="input" maxLength={80} value={r.name} placeholder={r.source_name} aria-label={`Name for ${r.source_name}`} onChange={(e) => update(r.id, { name: e.target.value })} />
                            <select className="select" value={r.account_type} aria-label={`Type of ${label}`} onChange={(e) => setType(r.id, e.target.value)}>
                              {d.types.map((t) => (
                                <option key={t.key} value={t.key}>
                                  {t.label}
                                </option>
                              ))}
                            </select>
                            {(r.account_type === "hysa" || r.account_type === "loan") && (
                              <label className="rate-edit">
                                <span>{r.account_type === "hysa" ? "APY" : "Interest rate"}</span>
                                <span className="rate-box">
                                  <input
                                    className="input"
                                    inputMode="decimal"
                                    maxLength={6}
                                    value={r.rate}
                                    placeholder={r.auto ? Number(r.auto).toFixed(2) : r.account_type === "hysa" ? "3.80" : "6.50"}
                                    aria-label={`${r.account_type === "hysa" ? "APY" : "Interest rate"} for ${label}`}
                                    onChange={(e) => update(r.id, { rate: e.target.value.replace(/[^0-9.]/g, "").replace(/^(\d*\.?\d{0,2}).*$/, "$1") })}
                                  />
                                  <span aria-hidden="true">%</span>
                                </span>
                                {!r.rate && r.auto && <em>automatic</em>}
                              </label>
                            )}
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
              ),
            }
          })}
      />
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

const sourcesNote = (dups: AccountFull[]) => {
  const names = [...new Set(dups.flatMap((x) => [x.source, (x as AccountFull & { kept: AccountFull }).kept.source]))]
  return names.length ? `These accounts are seen by ${names.join(" and ")}.` : "An account seen by two sources counts once."
}

/** One account seen through two sources: the name each calls it, and which one counts. */
function DuplicatePair({ x, run }: { x: AccountFull & { kept: AccountFull }; run: PageProps["run"] }) {
  // The same order on every row, and nothing picked to start with: which copy counts is the app's call until you choose.
  const sides = [x.kept, x].sort((p, q) => p.source.localeCompare(q.source))
  const [choice, setChoice] = useState<string | null>(null)
  const save = async () => {
    const pick = sides.find((a) => a.id === choice)
    if (!pick) return
    const ok = await confirmDialog(`Count only ${pick.source} for ${x.kept.name}?\n\nSome transactions may not appear if only one source is used.`, { confirm: "Save", danger: false })
    if (!ok) return setChoice(null)
    if (pick.id === x.kept.id) setChoice(null)
    else if (await run(api.useThisCopy(x.id))) setChoice(null)
  }
  return (
    <li className="rec dup-row">
      <div className="grow dup-names">
        {sides.map((a) => (
          <div key={a.id}>
            <span className="dup-src">{a.source}</span>
            <span className="t">{a.name}</span>
          </div>
        ))}
      </div>
      <div className="seg dup-seg" role="group" aria-label={`Count only one source for ${x.kept.name}`}>
        {sides.map((a) => (
          <button key={a.id} type="button" aria-pressed={choice === a.id} onClick={() => setChoice(choice === a.id ? null : a.id)}>
            {a.source}
          </button>
        ))}
      </div>
      {choice && (
        <button className="btn-accent" onClick={save}>
          Save
        </button>
      )}
      <button className="btn-ghost" onClick={() => run(api.notADuplicate(x.id))}>
        Not a duplicate
      </button>
    </li>
  )
}

type RowDnd = { dragging: boolean; over: boolean; start: () => void; end: () => void; hover: (e: React.DragEvent) => void; drop: () => void }

function Row({ a, action, dnd }: { a: AccountFull; action?: ReactNode; dnd?: RowDnd }) {
  return (
    <li className={`rec${dnd?.dragging ? " dragging" : ""}${dnd?.over ? " drop-here" : ""}`} onDragOver={dnd?.hover} onDrop={(e) => { e.preventDefault(); dnd?.drop() }}>
      {dnd && (
        <span
          className="drag-handle"
          draggable
          title="Drag to reorder"
          aria-hidden="true"
          onDragStart={(e) => {
            e.dataTransfer.effectAllowed = "move"
            e.dataTransfer.setData("text/plain", a.id)
            const li = e.currentTarget.closest("li")
            if (li) e.dataTransfer.setDragImage(li, 12, 12)
            dnd.start()
          }}
          onDragEnd={dnd.end}
        >
          ⋮⋮
        </span>
      )}
      <a className="grow acct-link" href={`#/accounts/${a.id}`}>
        <div className="t">
          {a.name} {a.is_manual && <span className="pending-tag">Manual</span>} {a.stale && <span className="pending-tag warn-tag">No new data in 3+ days</span>}
        </div>
        <div className="s">
          {a.institution || "—"} · {a.type_label}
          {a.apy && ` · ${a.apy.percent.toFixed(2)}% ${a.account_type === "loan" ? "interest" : "APY"}${a.apy.source === "estimated" ? " (est.)" : ""}`}
          {a.balance_date && ` · Updated ${longDate(a.balance_date)}`}
        </div>
      </a>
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
  const { isShut, toggle } = useCollapsed()
  // Drag an account onto another one in its group and the new order is saved straight away.
  const [drag, setDrag] = useState<{ id: string; over: string | null } | null>(null)
  const reorder = async (groupKey: string, fromId: string, toId: string) => {
    if (!d || fromId === toId) return
    const groups = d.groups.map((g) => {
      if (g.key !== groupKey) return g
      const from = g.accounts.find((x) => x.id === fromId)!
      const without = g.accounts.filter((x) => x.id !== fromId)
      const forward = g.accounts.indexOf(from) < g.accounts.findIndex((x) => x.id === toId)
      without.splice(without.findIndex((x) => x.id === toId) + (forward ? 1 : 0), 0, from)
      return { ...g, accounts: without }
    })
    setD({ ...d, groups })
    await run(api.arrangeAccounts(groups.flatMap((g) => g.accounts).map((x) => ({ id: x.id, name: x.name, account_type: x.account_type, hidden: false }))))
  }
  const [pair, setPair] = useState({ keep: "", duplicate: "" })
  const [linking, setLinking] = useState(false)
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
      {!editing && (
        <Columns
          items={d.groups.map((g) => ({
            key: g.key,
            weight: isShut(g.key) ? 0 : g.accounts.length,
            node: (
              <section className="card">
                <FoldHead title={g.label} shut={isShut(g.key)} onToggle={() => toggle(g.key)}>
                  <span className="num" style={{ fontWeight: 600 }}>
                    {dollars(g.total_cents)}
                    {g.key === "credit" || g.key === "loans" ? " owed" : ""}
                  </span>
                </FoldHead>
                {!isShut(g.key) && (
                  <ul className="rec-list">
                    {g.accounts.map((a) => (
                      <Row
                        key={a.id}
                        a={a}
                        dnd={{
                          dragging: drag?.id === a.id,
                          over: drag?.over === a.id,
                          start: () => setDrag({ id: a.id, over: null }),
                          end: () => setDrag(null),
                          hover: (e) => {
                            if (!drag || drag.id === a.id || !g.accounts.some((x) => x.id === drag.id)) return
                            e.preventDefault()
                            if (drag.over !== a.id) setDrag({ id: drag.id, over: a.id })
                          },
                          drop: () => {
                            if (drag && g.accounts.some((x) => x.id === drag.id)) reorder(g.key, drag.id, a.id)
                            setDrag(null)
                          },
                        }}
                      />
                    ))}
                  </ul>
                )}
              </section>
            ),
          }))}
        />
      )}
      {!editing && (d.duplicates.length > 0 || d.groups.length > 1) && (
        <section className="card">
          <FoldHead title="Seen through two sources" shut={isShut("duplicates")} onToggle={() => toggle("duplicates")}>
            <button type="button" className="btn-outline" onClick={() => setLinking((l) => !l)}>
              {linking ? "Cancel" : "Combine two accounts"}
            </button>
          </FoldHead>
          {!isShut("duplicates") && (
            <>
              <p className="hint" style={{ marginTop: -8 }}>
                {sourcesNote(d.duplicates)} Transactions are combined between them and duplicates are removed. To count just one source, pick it and save.
              </p>
              {linking && (
                <form
                  className="inline-form link-form"
                  onSubmit={async (e) => {
                    e.preventDefault()
                    if (await run(api.markDuplicate(pair.keep, pair.duplicate))) {
                      setLinking(false)
                      setPair({ keep: "", duplicate: "" })
                    }
                  }}
                >
                  <label>
                    The account that counts
                    <select className="select" value={pair.keep} onChange={(e) => setPair({ ...pair, keep: e.target.value })}>
                      <option value="">Choose…</option>
                      {d.groups.flatMap((g) => g.accounts).map((a) => (
                        <option key={a.id} value={a.id} disabled={a.id === pair.duplicate}>
                          {a.name} · {a.institution || a.source}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label>
                    Its second copy
                    <select className="select" value={pair.duplicate} onChange={(e) => setPair({ ...pair, duplicate: e.target.value })}>
                      <option value="">Choose…</option>
                      {d.groups.flatMap((g) => g.accounts).map((a) => (
                        <option key={a.id} value={a.id} disabled={a.id === pair.keep}>
                          {a.name} · {a.institution || a.source}
                        </option>
                      ))}
                    </select>
                  </label>
                  <button className="btn-accent" disabled={!pair.keep || !pair.duplicate}>
                    Link them
                  </button>
                </form>
              )}
              {d.duplicates.length === 0 && !linking && <div className="empty">None yet. If the same account shows up twice, use Link two accounts.</div>}
              <ul className="rec-list">
                {d.duplicates.map((x) => (
                  <DuplicatePair key={x.id} x={x} run={run} />
                ))}
              </ul>
            </>
          )}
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
        className="inline-form link-form"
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
  const [open, setOpen] = useState(false)
  return (
    <section className="card">
      <h2>APY</h2>
      <div className="apy-hero">
        {apy ? (
          <>
            <span className="big">
              {apy.percent.toFixed(2)}
              <small>%</small>
            </span>
            <span className={`chip-src ${apy.source}`}>{apy.note}</span>
          </>
        ) : (
          <span className="muted">Banks don't send the rate. Enter it yourself, or put it in the account's name, like “3.80% APY”.</span>
        )}
      </div>
      {open ? (
        <form
          className="rate-form"
          onSubmit={async (e) => {
            e.preventDefault()
            if (await run(api.saveApy(id, rate))) setOpen(false)
          }}
        >
          <span className="rate-box">
            <input className="input" autoFocus inputMode="decimal" maxLength={6} placeholder="3.80" aria-label="APY percent" value={rate} onChange={(e) => setRate(e.target.value.replace(/[^0-9.]/g, "").replace(/^(\d*\.?\d{0,2}).*$/, "$1"))} />
            <span aria-hidden="true">%</span>
          </span>
          <button className="btn-accent">Save</button>
          <button type="button" className="btn-ghost" onClick={() => setOpen(false)}>
            Cancel
          </button>
          {apy?.source === "yours" && (
            <button
              type="button"
              className="btn-ghost"
              onClick={async () => {
                if (await run(api.saveApy(id, ""))) setOpen(false)
              }}
            >
              Use the automatic rate
            </button>
          )}
        </form>
      ) : (
        <div className="btn-row">
          <button type="button" className="btn-outline" onClick={() => setOpen(true)}>
            {apy?.source === "yours" ? "Change APY" : "Set my APY"}
          </button>
        </div>
      )}
    </section>
  )
}

const RANGE_KEY = "lumaurel-balance-range"
const RANGES = [
  ["1m", "1M"],
  ["3m", "3M"],
  ["6m", "6M"],
  ["ytd", "YTD"],
  ["1y", "1Y"],
  ["all", "All"],
  ["custom", "Custom"],
] as const
type RangeKey = (typeof RANGES)[number][0]
/** The last day of a "YYYY-MM" month, as an ISO date. */
function monthLast(key: string): string {
  const [y, m] = key.split("-").map(Number)
  return new Date(Date.UTC(y, m, 0)).toISOString().slice(0, 10)
}
/** An ISO date moved by whole days. */
function shiftDays(iso: string, days: number): string {
  const [y, m, d] = iso.split("-").map(Number)
  const t = new Date(Date.UTC(y, m - 1, d + days))
  return t.toISOString().slice(0, 10)
}
/** The history points inside the chosen range (months count back from today; Custom uses its own two dates). */
function inRange(history: [string, number][], range: RangeKey, custom: { from: string; to: string }, today: string): [string, number][] {
  let from = ""
  let to = today
  if (range === "1m") from = shiftDays(today, -30)
  else if (range === "3m") from = shiftDays(today, -91)
  else if (range === "6m") from = shiftDays(today, -182)
  else if (range === "1y") from = shiftDays(today, -365)
  else if (range === "ytd") from = `${today.slice(0, 4)}-01-01`
  else if (range === "custom") {
    from = custom.from
    to = custom.to || today
  }
  return history.filter(([day]) => day >= from && day <= to)
}

export function AccountPage({ id, o, version, run }: PageProps & { id: string }) {
  const [d, setD] = useState<One | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [f, setF] = useState<{ display_name: string; account_type: string; hidden: boolean; include_in_spending: boolean } | null>(null)
  const [bal, setBal] = useState({ balance: "", date: "" })
  const [openId, setOpenId] = useState<string | null>(null)
  const { isShut, toggle } = useCollapsed()
  const [range, setRange] = useState<RangeKey>(() => (RANGES.some(([k]) => k === localStorage.getItem(RANGE_KEY)) ? (localStorage.getItem(RANGE_KEY) as RangeKey) : "1y"))
  const [custom, setCustom] = useState({ from: "", to: "" })
  // The month the Change card, the Transactions card and the list at the bottom show; undefined is this month.
  const [month, setMonth] = useState<string | undefined>(undefined)
  useEffect(() => setMonth(undefined), [id])
  useEffect(() => {
    api.account(id, month).then(
      (x) => {
        setD(x)
        setF({ display_name: x.account.name, account_type: x.account.account_type, hidden: x.account.hidden, include_in_spending: x.account.include_in_spending })
        setBal({ balance: "", date: x.today })
      },
      (e: Error) => setError(e.message),
    )
  }, [id, version, month])
  if (error) return <Failed error={error} />
  if (!d || !f) return <Loading />
  const a = d.account
  // What the month moved the balance by (what's owed, for a card or loan).
  const change = d.month_change_cents
  const todayKey = d.today.slice(0, 7)
  const monthName = monthTitle(d.month.key, todayKey)
  const owed = a.group === "credit" || a.group === "loans"
  // The balance at the end of the month shown (today's for the month under way).
  const shownBalance = d.month.current ? a.balance_cents : d.month_balance?.cents ?? null
  const shown = inRange(d.history, range, custom, d.today)
  return (
    <>
      <PageHead title={a.name} sub={`${a.institution || "Manual"} · ${a.type_label}`} back={{ href: "#/accounts", label: "Accounts" }}>
        {a.is_manual && (
          <a className="btn-accent" href={`/settings/import?account=${a.id}`}>
            Import CSV
          </a>
        )}
        <MonthSwitch monthKey={d.month.key} label={d.month.label} current={d.month.current} onChange={(k) => setMonth(k && k >= todayKey ? undefined : k)} />
      </PageHead>
      <div className="kpis">
        <Stat label={a.group === "credit" || a.group === "loans" ? "Owed" : "Balance"} value={shownBalance == null ? "—" : money(shownBalance)} sub={d.month.current ? (a.balance_date ? `updated ${longDate(a.balance_date)}` : "no balance yet") : shownBalance == null ? `No balance for ${monthName}` : `End of ${monthName}`} />
        <Stat label="Change" value={change == null ? "—" : signed(change, dollars)} tone={change == null || change === 0 ? undefined : change > 0 !== owed ? "good" : "bad"} sub={change == null ? `No balances in ${monthName}` : d.month.current ? `So far in ${monthName}` : `In ${monthName}`} />
        <Stat label="Transactions" value={d.month_count.toLocaleString()} sub={d.month.current ? `So far in ${monthName}` : `In ${monthName}`} />
        <Stat label="Source" value={a.is_manual ? "Manual" : "Synced"} sub={a.is_manual ? "You enter balances" : `${d.last_sync_label}${a.stale ? " · no new data in 3+ days" : ""}`} />
      </div>
      <div className="row">
        <section className="card" style={{ flex: "2 1 520px" }}>
          <div className="card-head">
            <h2>Balance history</h2>
            {d.history.length > 1 && (
              <div className="range-bar">
                <div className="seg" role="group" aria-label="Date range">
                  {RANGES.map(([k, label]) => (
                    <button
                      key={k}
                      aria-pressed={range === k}
                      onClick={() => {
                        setRange(k)
                        localStorage.setItem(RANGE_KEY, k)
                        if (k === "custom" && !custom.from) setCustom({ from: shiftDays(d.today, -90), to: d.today })
                      }}
                    >
                      {label}
                    </button>
                  ))}
                </div>
                {range === "custom" && (
                  <span className="range-dates">
                    <input className="input" type="date" aria-label="From" min={d.history[0][0]} max={custom.to || d.today} value={custom.from} onChange={(e) => setCustom({ ...custom, from: e.target.value })} />
                    <span className="muted">to</span>
                    <input className="input" type="date" aria-label="To" min={custom.from || d.history[0][0]} max={d.today} value={custom.to} onChange={(e) => setCustom({ ...custom, to: e.target.value })} />
                  </span>
                )}
              </div>
            )}
          </div>
          {d.history.length <= 1 ? (
            <div className="empty">Not enough history yet. {a.is_manual ? "It grows as you add balances" : "It fills in as daily syncs run"}</div>
          ) : shown.length > 1 ? (
            <>
              <AreaChart points={shown} label={`${a.name} balance history`} />
              {d.estimated_until && <p className="hint">Before {txnDate(d.estimated_until)} the balances are worked out from the transactions.</p>}
            </>
          ) : (
            <div className="empty">Not enough balances in this range. Try a wider one.</div>
          )}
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
                  <input className="input" type="date" required max={d.today} value={bal.date} aria-label="Updated" onChange={(e) => setBal({ ...bal, date: e.target.value })} />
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
      {!!d.holdings?.length && <Holdings d={{ holdings: d.holdings }} period={false} scope="account" />}
      <section className="tx-card">
        <div className="tx-head">
          <FoldHead title={`${monthName} Transactions`} shut={isShut("account-recent")} onToggle={() => toggle("account-recent")}>
            <a className="btn-outline" href={`#/transactions?account=${a.id}`}>
              All transactions
            </a>
          </FoldHead>
        </div>
        {!isShut("account-recent") && (
        <>
        <table className="tx tx-mini">
          <tbody>
            {d.recent.map((t) => (
              <tr key={t.id} className={t.pending ? "is-pending" : undefined} onClick={() => setOpenId(t.id)}>
                <td className="muted" style={{ width: 80 }}>
                  {txnDate(t.date)}
                </td>
                <td>
                  <div className="merchant">
                    <button className="link-btn">{t.title}</button>
                    <PendingTag pending={t.pending} />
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
        {d.more && (
          <div className="empty">
            Showing the latest {d.recent.length}. <a href={`#/transactions?account=${a.id}&from=${d.month.start}&to=${monthLast(d.month.key)}`}>See them all</a>
          </div>
        )}
        {d.recent.length === 0 && (
          <div className="empty">
            No transactions in {monthName}{a.is_manual && <>. <a href="/settings/import">Import a CSV file</a></>}
          </div>
        )}
        </>
        )}
      </section>
      {d.recent.some((t) => t.id === openId) && <RowPanel t={d.recent.find((t) => t.id === openId)!} categories={o.categories} run={run} onClose={() => setOpenId(null)} />}
    </>
  )
}
