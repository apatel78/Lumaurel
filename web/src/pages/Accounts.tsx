import { usePhone } from "../components/Phone"
import { RowMenu } from "../components/Popover"
import { useEffect, useRef, useState, type ReactNode } from "react"
import { useLoad } from "../components/load"
import { api, type AccountFull, type AccountPage as One, type AccountsPage as Data, type LoanTerms, type Apy } from "../api"
import { changed, money, monthTitle, shortDate, parseDate, signed, toInput, txnDate, within } from "../format"
import { AreaChart } from "../components/Charts"
import { Chips, MonthSwitch, PageHead, Stat, useReturnFocus } from "../components/Bits"
import { TxnTable } from "../components/TxnTable"
import { RowPanel, useOpenRow } from "../components/TxnPanel"
import { Holdings, payoffLine } from "./Investments"
import { confirmDialog } from "../confirm"
import { Grip, SortableList, type Handle } from "../components/Sortable"
import { CardRewards } from "../components/Rewards"
import { Card, FoldCard, FoldHead, useCollapsed } from "../components/Fold"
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
        For anything Plaid and SimpleFIN can't reach (a student loan, an HSA, a car). You update its balance yourself.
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

type Draft = { id: string; saved: { name: string; account_type: string; hidden: boolean }; name: string; source_name: string; institution: string | null; account_type: string; hidden: boolean; wasHidden?: boolean; rate: string; rate0: string; auto?: string }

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
      ...d.groups.flatMap((g) => g.accounts.map((a) => ({ id: a.id, saved: { name: a.name, account_type: a.account_type, hidden: a.hidden }, name: a.name, source_name: a.source_name, institution: a.institution, account_type: a.account_type, hidden: false, ...rateOf(a) }))),
      ...d.hidden.map((a) => ({ id: a.id, saved: { name: a.name, account_type: a.account_type, hidden: a.hidden }, name: a.name, source_name: a.source_name, institution: a.institution, account_type: a.account_type, hidden: true, wasHidden: true, ...rateOf(a) })),
    ],
  )
  const [saving, setSaving] = useState(false)
  const form = useRef<HTMLDivElement>(null)
  useEffect(() => form.current?.querySelector<HTMLElement>("input")?.focus({ preventScroll: true }), [])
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
  // A group's accounts in their new order; the other groups stay as they are.
  const reorder = (g: string, next: Draft[]) => setRows((rs) => [...rs.filter((r) => groupOf[r.account_type] !== g), ...next])
  const save = async () => {
    setSaving(true)
    const ordered = groups.flatMap((g) => inGroup(g.key)).map(({ id, name, account_type, hidden, saved }) => ({ id, ...changed({ name, account_type, hidden }, saved) }))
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
    <div className="edit-accounts" ref={form} onKeyDown={(e) => e.key === "Escape" && onDone()}>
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
                  <SortableList items={list} label={(r) => r.name || r.source_name} onOrder={(next) => reorder(g.key, next)}>
                    {(r, grip, i) => {
                      const label = r.name || r.source_name
                      return (
                        <li key={r.id} className={`rec edit-rec${r.hidden ? " edit-hidden" : ""}`}>
                          <Grip {...grip} />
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
                              {r.hidden && (r.wasHidden ? " · Hidden, left out of all totals" : " · Will be hidden, and its transactions leave Spending and Income too")}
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
                    }}
                  </SortableList>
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

/** Where a copy comes from. A removed connection's copies are told apart by the bank, or their last day. */
function sourceName(a: AccountFull, other: AccountFull): string {
  if (a.source !== "Disconnected") return a.source
  const last = a.balance_date ? `until ${txnDate(a.balance_date)}` : "disconnected"
  return a.institution && a.institution !== other.institution ? `${a.institution}, ${last}` : `Disconnected, ${last}`
}

/** Two accounts that look like one: you say which it is. */
function SameMaybe({ pairs, run }: { pairs: NonNullable<Data["same_maybe"]>; run: PageProps["run"] }) {
  return (
    <section className="card">
      <h2>Are these the same account?</h2>
      <ul className="rec-list">
        {pairs.map(({ kept, duplicate, why }) => (
          <li key={kept.id + duplicate.id} className="rec dup-row">
            <div className="grow dup-names">
              {[kept, duplicate].map((a) => (
                <div key={a.id}>
                  <span className="dup-src">{a.source}</span>
                  <span className="t">{a.name}</span>
                  <span className="num">{a.balance_cents == null ? "" : money(a.balance_cents)}</span>
                </div>
              ))}
              <div className="s">{why}</div>
            </div>
            <button className="btn-accent" onClick={() => run(api.markDuplicate(kept.id, duplicate.id))}>
              Combine
            </button>
            <button className="btn-ghost" onClick={() => run(api.differentAccounts(kept.id, duplicate.id))}>
              Different accounts
            </button>
          </li>
        ))}
      </ul>
    </section>
  )
}

const sourcesNote = (dups: AccountFull[]) => {
  const names = [...new Set(dups.flatMap((x) => [x.source, (x as AccountFull & { kept: AccountFull }).kept.source]))].filter((n) => n !== "Disconnected")
  return names.length > 1 ? `These accounts are seen by ${names.join(" and ")}.` : "An account seen by two sources counts once."
}

/** One account seen through two sources: the name each calls it, and which one counts. */
function DuplicatePair({ x, run }: { x: AccountFull & { kept: AccountFull }; run: PageProps["run"] }) {
  // The same order on every row; the copy that counts now is marked, and picking it changes nothing.
  const sides = [x.kept, x].sort((p, q) => p.source.localeCompare(q.source))
  const label = (a: AccountFull) => sourceName(a, a.id === x.id ? x.kept : x)
  const [choice, setChoice] = useState<string | null>(null)
  const save = async () => {
    const pick = sides.find((a) => a.id === choice)
    if (!pick) return
    const ok = await confirmDialog(`Make ${label(pick)} the main copy of ${x.kept.name}?\n\nTransactions from both stay combined.`, { confirm: "Save", danger: false })
    if (!ok) return setChoice(null)
    if (await run(api.useThisCopy(x.id))) setChoice(null)
  }
  return (
    <li className="rec dup-row">
      <div className="grow dup-names">
        {sides.map((a) => (
          <div key={a.id}>
            <span className="dup-src">{label(a)}</span>
            <span className="t">{a.name}</span>
            {a.id === x.kept.id && <span className="pending-tag">Main copy</span>}
          </div>
        ))}
      </div>
      <div className="seg dup-seg" role="group" aria-label={`Main copy of ${x.kept.name}`}>
        {sides.map((a) => (
          <button key={a.id} type="button" aria-pressed={(choice ?? x.kept.id) === a.id} onClick={() => setChoice(choice === a.id || a.id === x.kept.id ? null : a.id)}>
            {label(a)}
          </button>
        ))}
      </div>
      {choice && (
        <button className="btn-accent" onClick={save}>
          Save
        </button>
      )}
      <button className="btn-ghost" onClick={async () => {
          const ok = await confirmDialog(`Count both copies of ${x.kept.name}?\n\n${label(x)} becomes an account of its own, so its balance and transactions are added to your totals.`, { confirm: "Not a duplicate", danger: false })
          if (ok) run(api.notADuplicate(x.id))
        }}>
        Not a duplicate
      </button>
    </li>
  )
}

/** What a synced account that fell behind says: since when, if its balance tells. */
function staleNote(a: { balance_date: string | null }): string {
  const old = a.balance_date && Date.now() - parseDate(a.balance_date).getTime() > 3 * 86_400_000
  return old ? `No new data since ${txnDate(a.balance_date!)}` : "No balance yet"
}

/** `mixed`: something else is behind, so the ones that are current say so. */
function Row({ a, action, grip, mixed }: { a: AccountFull; action?: ReactNode; grip?: Handle; mixed?: boolean }) {
  const phone = usePhone()
  return (
    <li className="rec">
      {grip && !phone && <Grip {...grip} />}
      <a className="grow acct-link" href={`#/accounts/${a.id}`}>
        <div className="t">
          {a.name} {a.is_manual && <span className="pending-tag">Manual</span>} {a.source === "Disconnected" && !a.closed_on ? <span className="pending-tag warn-tag">Disconnected</span> : a.stale && !a.closed_on && <span className="pending-tag warn-tag">{staleNote(a)}</span>}
        </div>
        <div className="s">
          {a.institution || "—"} · {a.type_label}
          {a.apy && ` · ${a.apy.percent.toFixed(2)}% ${a.account_type === "loan" ? "interest" : "APY"}${a.apy.source === "estimated" ? " (est.)" : ""}`}
          {a.closed_on ? ` · Closed ${within(shortDate(a.closed_on))}` : a.updated_on && (!a.stale || a.source === "Disconnected") && !(phone && (!mixed || a.is_manual) && shortDate(a.updated_on) === "Today") && ` · Updated ${within(shortDate(a.updated_on))}`}
        </div>
      </a>
      <div className="num amt">{a.balance_cents == null ? "—" : money(a.balance_cents)}</div>
      {action}
    </li>
  )
}

export function AccountsPage({ version, run }: PageProps) {
  const { d, setD, trouble, waiting } = useLoad<Data>(() => api.accounts(), [version])
  // "Add account" on the Get started card lands with the form already open.
  const [adding, setAdding] = useState(() => location.hash.includes("add=1"))
  const [showHidden, setShowHidden] = useState(false)
  const [showClosed, setShowClosed] = useState(false)
  const [editing, setEditing] = useState(false)
  const { isShut, toggle } = useCollapsed()
  // Drag an account to another place in its group and the new order is saved straight away.
  const reorder = (groupKey: string, accounts: AccountFull[]) => {
    if (!d) return
    const groups = d.groups.map((g) => (g.key === groupKey ? { ...g, accounts } : g))
    setD({ ...d, groups })
    run(api.arrangeAccounts(groups.flatMap((g) => g.accounts).map((x) => ({ id: x.id }))))
  }
  const [pair, setPair] = useState({ keep: "", duplicate: "" })
  const [linking, setLinking] = useState(false)
  const phone = usePhone()
  if (!d) return waiting
  const total = (keys: string[]) => d.groups.filter((g) => keys.includes(g.key)).reduce((s, g) => s + g.total_cents, 0)
  const assets = total(["cash", "investments", "hsa", "other"])
  const owed = total(["credit", "loans"])
  return (
    <>
      <PageHead title="Accounts" sub={d.attention?.[0] ?? `Synced ${within(d.last_sync_label)}`}>
        <a className="btn-outline wide-only" href="/settings/connections">
          Connections
        </a>
        {!phone && !editing && d.groups.length > 0 && (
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
          {phone ? "Add" : "Add manual account"}
        </button>
        {phone && !editing && (
          <RowMenu
            label="More for Accounts"
            items={[
              ...(d.groups.length ? [{ label: "Edit and reorder", onPick: () => (setAdding(false), setEditing(true)) }] : []),
              { label: "Connections", onPick: () => location.assign("/settings/connections") },
            ]}
          />
        )}
      </PageHead>
      {trouble}
      {adding && <AddAccount types={d.types} today={d.today} run={run} onDone={() => setAdding(false)} />}
      <div className="kpis">
        <Stat label="Net worth" value={money(assets - owed)} />
        <Stat label="Assets" value={money(assets)} tone="good" />
        <Stat label="Owed" value={money(owed)} sub="Cards and loans" />
        <Stat label="Accounts" value={String(d.groups.reduce((s, g) => s + g.accounts.length, 0))} sub={d.hidden.length ? `${d.hidden.length} hidden` : "None hidden"} />
      </div>
      {!editing && !!d.same_maybe?.length && <SameMaybe pairs={d.same_maybe} run={run} />}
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
                    {money(g.total_cents)}
                    {g.key === "credit" || g.key === "loans" ? " owed" : ""}
                  </span>
                </FoldHead>
                {!isShut(g.key) && (
                  <SortableList items={g.accounts} label={(a) => a.name} onOrder={(next) => reorder(g.key, next)}>
                    {(a, grip) => <Row key={a.id} a={a} grip={grip} mixed={!!d.attention?.length} />}
                  </SortableList>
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
              {d.duplicates.length > 0 && (
                <p className="hint" style={{ marginTop: -8 }}>
                  {sourcesNote(d.duplicates)} Transactions are combined between them and each one counts once. The one you had first is the main copy; to change it, pick the other and save.
                </p>
              )}
              {linking && (
                <form
                  className="inline-form link-form"
                  onKeyDown={(e) => e.key === "Escape" && setLinking(false)}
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
                    <select className="select" autoFocus value={pair.keep} onChange={(e) => setPair({ ...pair, keep: e.target.value })}>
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
                    Combine them
                  </button>
                </form>
              )}
              {d.duplicates.length === 0 && !linking && <div className="muted" style={{ fontSize: 13 }}>If the same account shows up twice, combine them so it counts once</div>}
              <ul className="rec-list">
                {d.duplicates.map((x) => (
                  <DuplicatePair key={x.id} x={x} run={run} />
                ))}
              </ul>
            </>
          )}
        </section>
      )}
      {!editing && !!d.closed?.length && (
        <section className="card">
          <button className="link-btn" onClick={() => setShowClosed((s) => !s)}>
            {showClosed ? "Hide" : "Show"} {d.closed.length} closed account{d.closed.length === 1 ? "" : "s"}
          </button>
          {showClosed && (
            <ul className="rec-list">
              <li className="hint">Closed accounts leave today's totals. Their transactions and past balances still count where they happened</li>
              {d.closed.map((a) => (
                <Row
                  key={a.id}
                  a={a}
                  action={
                    <button type="button" className="btn-ghost" aria-label={`Reopen ${a.name}`} onClick={() => run(api.closeAccount(a.id, ""))}>
                      Reopen
                    </button>
                  }
                />
              ))}
            </ul>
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
    <FoldCard id="ac-payoff" title="Payoff">
      <p className="muted" style={{ margin: 0 }}>
        {!line ? (terms.rate_bps == null ? "Add the interest rate to see when it's paid off" : "Add the monthly payment to see when it's paid off") : line.startsWith("paid") ? `At this pace it's ${line}` : "At this pace " + line}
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
    </FoldCard>
  )
}

function ApyCard({ id, apy, run }: { id: string; apy: Apy | null; run: PageProps["run"] }) {
  const [rate, setRate] = useState(apy?.source === "yours" ? String(apy.percent) : "")
  const [open, setOpen] = useState(false)
  return (
    <FoldCard id="ac-apy" title="APY">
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
    </FoldCard>
  )
}

const RANGE_KEY = "lumaurel-balance-range"
/** The dates of the custom range, kept with it. */
function savedDates(): { from: string; to: string } {
  try {
    const v = JSON.parse(localStorage.getItem(`${RANGE_KEY}-custom`) ?? "null")
    if (typeof v?.from === "string" && typeof v?.to === "string") return { from: v.from, to: v.to }
  } catch {
    // Start over.
  }
  return { from: "", to: "" }
}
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

/** Name, type and what counts. What you've typed stays while the page refreshes, and only what you changed is saved. */
function SettingsCard({ d, run }: { d: One; run: PageProps["run"] }) {
  const a = d.account
  const [edits, setEdits] = useState<{ display_name?: string; account_type?: string; hidden?: boolean; include_in_spending?: boolean }>({})
  const [bal, setBal] = useState({ balance: "", date: d.today })
  const [closing, setClosing] = useState<string | null>(null)
  // Once saved, show what the server has as soon as it arrives.
  const saved = useRef(false)
  useEffect(() => {
    if (saved.current) setEdits({})
    saved.current = false
  }, [d])
  const f = { display_name: a.name, account_type: a.account_type, hidden: a.hidden, include_in_spending: a.include_in_spending, ...edits }
  const line = { borderTop: "1px solid var(--line-soft)", paddingTop: 14 }
  return (
    <FoldCard id="ac-settings" title="Settings" style={{ flex: "1 1 320px" }}>
      <form
        className="form-grid one"
        onSubmit={async (e) => {
          e.preventDefault()
          saved.current = true
          if (!(await run(api.updateAccount(a.id, changed(f, { display_name: a.name, account_type: a.account_type, hidden: a.hidden, include_in_spending: a.include_in_spending }))))) saved.current = false
        }}
      >
        <label>
          Name
          <input className="input" maxLength={80} value={f.display_name} placeholder={a.source_name} onChange={(e) => setEdits({ ...edits, display_name: e.target.value })} />
        </label>
        <label>
          Type
          <select className="select" value={f.account_type} onChange={(e) => setEdits({ ...edits, account_type: e.target.value })}>
            {d.types.map((t) => (
              <option key={t.key} value={t.key}>
                {t.label}
              </option>
            ))}
          </select>
        </label>
        <label className="check">
          <input type="checkbox" checked={f.include_in_spending} onChange={(e) => setEdits({ ...edits, include_in_spending: e.target.checked })} />
          Count its purchases as spending
        </label>
        {a.duplicate_of ? (
          <p className="hint">This is a second copy of another account (it arrives through two sources), so it stays hidden and isn't counted. Change that on the Accounts page.</p>
        ) : (
          <label className="check">
            <input type="checkbox" checked={f.hidden} onChange={(e) => setEdits({ ...edits, hidden: e.target.checked })} />
            Hide it from lists and totals, Spending and Income included
          </label>
        )}
        <div className="btn-row">
          <button className="btn-accent">Save</button>
        </div>
      </form>
      {a.is_manual && !a.closed_on && (
        <form
          className="form-grid one"
          style={line}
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
      {closing != null && (
        <form
          className="form-grid one"
          style={line}
          onKeyDown={(e) => e.key === "Escape" && setClosing(null)}
          onSubmit={async (e) => {
            e.preventDefault()
            if (await run(api.closeAccount(a.id, closing))) setClosing(null)
          }}
        >
          <label>
            Closed on
            <input className="input" type="date" autoFocus required max={d.today} value={closing} onChange={(e) => setClosing(e.target.value)} />
          </label>
          <p className="hint">It leaves your lists and today's totals. Its transactions and its part of your net worth history stay.</p>
          <div className="btn-row">
            <button className="btn-accent">Close account</button>
            <button type="button" className="btn-ghost" onClick={() => setClosing(null)}>
              Cancel
            </button>
          </div>
        </form>
      )}
      {closing == null && (!a.duplicate_of || a.is_manual) && (
        <div className="btn-row">
          {!a.duplicate_of &&
            (a.closed_on ? (
              <button type="button" className="btn-outline" onClick={() => run(api.closeAccount(a.id, ""))}>
                Reopen account
              </button>
            ) : (
              <button type="button" className="btn-ghost" onClick={() => setClosing(d.today)}>
                Close account…
              </button>
            ))}
          {a.is_manual && (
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
          )}
        </div>
      )}
    </FoldCard>
  )
}

const SHOWN_BALANCES = 12

/** Every balance you've recorded, to put right a typo or a wrong day. */
function PastBalances({ d, run }: { d: One; run: PageProps["run"] }) {
  const [edit, setEdit] = useState<{ was: string; date: string; balance: string } | null>(null)
  const [all, setAll] = useState(false)
  const rows = d.balances ?? []
  const id = d.account.id
  return (
    <FoldCard id="ac-balances" title="Past balances">
      <ul className="rec-list">
        {(all ? rows : rows.slice(0, SHOWN_BALANCES)).map(([day, cents]) =>
          edit?.was === day ? (
            <li key={day} className="rec">
              <form
                className="inline-form"
                onKeyDown={(e) => e.key === "Escape" && setEdit(null)}
                onSubmit={async (e) => {
                  e.preventDefault()
                  if (await run(api.recordBalance(id, edit.balance, edit.date, edit.was))) setEdit(null)
                }}
              >
                <input className="input" type="date" required max={d.today} aria-label="Date" value={edit.date} onChange={(e) => setEdit({ ...edit, date: e.target.value })} />
                <input className="input" autoFocus required inputMode="decimal" aria-label="Balance" value={edit.balance} onChange={(e) => setEdit({ ...edit, balance: e.target.value })} />
                <button className="btn-accent">Save</button>
                <button type="button" className="btn-ghost" onClick={() => setEdit(null)}>
                  Cancel
                </button>
              </form>
            </li>
          ) : (
            <li key={day} className="rec">
              <div className="grow">{shortDate(day)}</div>
              <div className="num amt">{money(cents)}</div>
              <div className="btn-row">
                <button className="btn-outline" aria-label={`Edit the balance on ${shortDate(day)}`} onClick={() => setEdit({ was: day, date: day, balance: (cents / 100).toFixed(2) })}>
                  Edit
                </button>
                <button
                  className="btn-ghost bad"
                  aria-label={`Delete the balance on ${shortDate(day)}`}
                  onClick={async () => (await confirmDialog(`Delete the ${money(cents)} balance from ${within(shortDate(day))}?`, { confirm: "Delete" })) && run(api.deleteBalance(id, day))}
                >
                  Delete
                </button>
              </div>
            </li>
          ),
        )}
      </ul>
      {rows.length > SHOWN_BALANCES && (
        <button className="link-btn small" onClick={() => setAll(!all)}>
          {all ? "Show fewer" : `Show all ${rows.length}`}
        </button>
      )}
    </FoldCard>
  )
}

export function AccountPage({ id, o, version, run }: PageProps & { id: string }) {
  const { isShut, toggle } = useCollapsed()
  const [range, setRange] = useState<RangeKey>(() => (RANGES.some(([k]) => k === localStorage.getItem(RANGE_KEY)) ? (localStorage.getItem(RANGE_KEY) as RangeKey) : "1y"))
  const [custom, setDates] = useState(savedDates)
  const setCustom = (v: { from: string; to: string }) => {
    setDates(v)
    localStorage.setItem(`${RANGE_KEY}-custom`, JSON.stringify(v))
  }
  // The month the Change card, the Transactions card and the list at the bottom show; undefined is this month.
  const [month, setMonth] = useState<string | undefined>(undefined)
  const { d, trouble, waiting } = useLoad<One>(() => api.account(id, month), [id, version, month])
  const [open, setOpenId] = useOpenRow(d?.recent)
  const phone = usePhone()
  if (!d) return waiting
  const a = d.account
  const settings = <SettingsCard d={d} run={run} />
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
      <PageHead title={a.name} sub={`${a.institution || "Manual"} · ${a.type_label}${a.closed_on ? ` · Closed ${within(shortDate(a.closed_on))}` : ""}`} back={{ href: "#/accounts", label: "Accounts" }}>
        {a.is_manual && (
          <a className="btn-accent" href={`/settings/import?account=${a.id}`}>
            Import CSV
          </a>
        )}
        <MonthSwitch monthKey={month ?? d.month.key} label={d.month.label} current={!month || d.month.current} onChange={(k) => setMonth(k && k >= todayKey ? undefined : k)} />
      </PageHead>
      {trouble}
      <div className="kpis">
        <Stat label={a.group === "credit" || a.group === "loans" ? "Owed" : "Balance"} value={shownBalance == null ? "—" : money(shownBalance)} sub={d.month.current ? (a.stale && a.balance_date ? `As of ${within(shortDate(a.balance_date))}` : a.updated_on ? `Updated ${within(shortDate(a.updated_on))}` : "No balance yet") : shownBalance == null ? `No balance for ${monthName}` : `End of ${monthName}`} />
        <Stat label="Change" value={change == null ? "—" : signed(change)} tone={change == null || change === 0 ? undefined : change > 0 !== owed ? "good" : "bad"} sub={change == null ? "Not enough balances to tell" : d.month.current ? `So far in ${monthName}` : `In ${monthName}`} />
        <Stat label="Transactions" value={d.month_count.toLocaleString()} sub={d.month.current ? `So far in ${monthName}` : `In ${monthName}`} />
        <Stat label="Source" value={a.is_manual ? "Manual" : a.sources?.length ? a.sources.join(" + ") : "Disconnected"} sub={a.is_manual ? "You enter balances" : !a.sources?.length ? "Connect its bank again to update it" : a.stale ? staleNote(a) : d.last_sync_label} />
      </div>
      <div className="row">
        <Card title="Balance history" style={{ flex: "2 1 520px" }} head={<>{d.history.length > 1 && (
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
            )}</>}>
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
        </Card>
        {!phone && settings}
      </div>
      {a.is_manual && !!d.balances?.length && <PastBalances d={d} run={run} />}
      {a.account_type === "hysa" && <ApyCard key={`${a.id}-${d.apy?.percent}-${d.apy?.source}`} id={a.id} apy={d.apy ?? null} run={run} />}
      {a.account_type === "credit_card" && <CardRewards id={a.id} o={o} version={version} run={run} />}
      {d.loan && <LoanTermsCard key={`${a.id}-${d.loan.rate_bps}-${d.loan.payment_cents}`} id={a.id} balance={a.balance_cents} terms={d.loan} run={run} />}
      {!!d.holdings?.length && <Holdings d={{ holdings: d.holdings }} period={false} scope="account" onCost={(securityId, cost) => run(api.saveCost(a.id, securityId, cost))} />}
      <section className="tx-card">
        <div className="tx-head">
          <FoldHead title={`${monthName} transactions`} shut={isShut("account-recent")} onToggle={() => toggle("account-recent")}>
            <a className="btn-outline" href={`#/transactions?account=${a.id}`}>
              All transactions
            </a>
          </FoldHead>
        </div>
        {!isShut("account-recent") && (
        <>
        <TxnTable
          rows={d.recent}
          cats={o.categories}
          onOpen={setOpenId}
          under={(t) => t.text !== t.title && <div className="raw">{t.text}</div>}
          amount={(t) => ({ tone: t.amount_cents > 0 ? "good" : "", text: signed(t.amount_cents) })}
        />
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
      {phone && settings}
      {open && <RowPanel t={open} categories={o.categories} run={run} onClose={() => setOpenId(null)} />}
    </>
  )
}
