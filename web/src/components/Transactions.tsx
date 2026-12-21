import { useEffect, useMemo, useRef, useState } from "react"
import { CategoryMark, categoryLabel } from "./CategoryMark"
import { api, type Account, type Category, type Trip, type Txn, type TxnPage } from "../api"
import { cap, money, shortDate, signed } from "../format"
import { TxnPanel } from "./TxnPanel"
import { PendingTag } from "./Bits"

type Show = "all" | "review" | "pending"

interface Props {
  accounts: Account[]
  categories: Category[]
  uncategorized: number
  query: string
  /** Bumped by the parent to make this re-fetch (after a sync, say). */
  version: number
  onChanged: (message: string) => void
  /** The full Transactions page: more rows, paging. The Overview shows a short list. */
  full?: boolean
}

export function CategoryPill({ t, cats }: { t: Txn; cats: Category[] }) {
  const cat = cats.find((c) => c.id === t.category_id)
  if (t.split_count > 0) return <span className="pill">Split · {t.split_count}</span>
  if (!cat) return <span className="pill-empty">{t.needs_review ? "Choose category" : "No category"}</span>
  return (
    <span className="pill">
      <CategoryMark c={cat} />
      <span className="pill-name">{cat.name}</span>
    </span>
  )
}

export function CategorySelect({ cats, value, onChange, label, placeholder = "Choose category" }: { cats: Category[]; value: number | null | ""; onChange: (id: number) => void; label: string; placeholder?: string }) {
  return (
    <select className="select" aria-label={label} value={value ?? ""} onChange={(e) => e.target.value && onChange(Number(e.target.value))}>
      <option value="" disabled>
        {placeholder}
      </option>
      {(["expense", "income", "transfer"] as const).map((kind) => (
        <optgroup key={kind} label={kind === "expense" ? "Spending" : kind === "income" ? "Income" : "Other"}>
          {cats
            .filter((c) => c.kind === kind && (!c.archived || c.id === value))
            .map((c) => (
              <option key={c.id} value={c.id}>
                {categoryLabel(c)}
              </option>
            ))}
        </optgroup>
      ))}
    </select>
  )
}

export function Transactions({ accounts, categories, uncategorized, query, version, onChanged, full }: Props) {
  // #/transactions?account=…&category=none links open the list already filtered.
  const initial = full ? new URLSearchParams(location.hash.split("?")[1] ?? "") : new URLSearchParams()
  const [show, setShow] = useState<Show>(initial.get("category") === "none" ? "review" : "all")
  const [category, setCategory] = useState(initial.get("category") === "none" ? "" : (initial.get("category") ?? ""))
  const [account, setAccount] = useState(initial.get("account") ?? "")
  const [pages, setPages] = useState(1)
  const [rows, setRows] = useState<Txn[] | null>(null)
  const [meta, setMeta] = useState<Omit<TxnPage, "rows"> | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [reload, setReload] = useState(0)
  const [openId, setOpenId] = useState<string | null>(null)
  const [trips, setTrips] = useState<Trip[]>([])
  const [newTrip, setNewTrip] = useState<string | null>(null)

  const params = useMemo(
    () => ({
      q: query.trim() || undefined,
      category: show === "review" ? "none" : category || undefined,
      status: show === "pending" ? "pending" : undefined,
      account: account || undefined,
    }),
    [query, show, category, account],
  )

  useEffect(() => setPages(1), [params])
  useEffect(() => {
    let live = true
    setError(null)
    // Re-fetch every loaded page so edits show in place.
    Promise.all(Array.from({ length: pages }, (_, i) => api.transactions({ ...params, page: String(i + 1) })))
      .then((ps) => {
        if (!live) return
        setRows(ps.flatMap((p) => p.rows))
        const last = ps[ps.length - 1]
        setMeta({ more: last.more, count: last.count, inflow_cents: last.inflow_cents, outflow_cents: last.outflow_cents })
      })
      .catch((e: Error) => live && setError(e.message))
    return () => {
      live = false
    }
  }, [params, version, reload, pages])
  useEffect(() => setSelected(new Set()), [params])
  useEffect(() => {
    api.trips().then((t) => setTrips(t.trips), () => {})
  }, [version, reload])

  const shown = full ? (rows ?? []) : (rows ?? []).slice(0, 25)
  const open = shown.find((r) => r.id === openId) ?? null
  const allChecked = shown.length > 0 && shown.every((r) => selected.has(r.id))
  const toggle = (id: string) =>
    setSelected((s) => {
      const n = new Set(s)
      if (n.has(id)) n.delete(id)
      else n.add(id)
      return n
    })

  // Shift-click picks everything between the last box and this one; Escape clears.
  const lastPick = useRef<number | null>(null)
  const pick = (i: number, shift: boolean) => {
    const from = lastPick.current
    lastPick.current = i
    if (!shift || from == null) return toggle(shown[i].id)
    const on = !selected.has(shown[i].id)
    setSelected((s) => {
      const n = new Set(s)
      for (const r of shown.slice(Math.min(from, i), Math.max(from, i) + 1)) {
        if (on) n.add(r.id)
        else n.delete(r.id)
      }
      return n
    })
  }
  useEffect(() => {
    if (!selected.size || openId) return
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setSelected(new Set())
    window.addEventListener("keydown", esc)
    return () => window.removeEventListener("keydown", esc)
  }, [selected.size, openId])

  const run = async (p: Promise<{ message: string }>) => {
    try {
      const r = await p
      onChanged(r.message)
      setSelected(new Set())
      setReload((n) => n + 1)
      return true
    } catch (e) {
      onChanged((e as Error).message)
      return false
    }
  }

  // The last bulk change can be put back; the button takes focus so the keyboard isn't lost.
  const [canUndo, setCanUndo] = useState(false)
  const undoButton = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    if (canUndo) undoButton.current?.focus()
  }, [canUndo])

  const ids = [...selected]
  const inTrip = shown.some((r) => selected.has(r.id) && r.trip_id != null)

  return (
    <section className="tx-card">
      <div className={selected.size ? "tx-head selecting" : "tx-head"}>
        <div>
          <h2>{full && meta ? `${meta.count.toLocaleString()} transaction${meta.count === 1 ? "" : "s"}` : "Transactions"}</h2>
          <div className="seg" role="group" aria-label="Show">
            <button aria-pressed={show === "all"} onClick={() => setShow("all")}>
              All
            </button>
            <button aria-pressed={show === "review"} onClick={() => setShow("review")}>
              To review {uncategorized > 0 && <span className="badge">{uncategorized}</span>}
            </button>
            <button aria-pressed={show === "pending"} onClick={() => setShow("pending")}>
              Pending
            </button>
          </div>
        </div>
        <div>
          {canUndo && selected.size === 0 && (
            <button ref={undoButton} className="btn-outline" onClick={async () => (await run(api.bulkUndo())) && setCanUndo(false)}>
              Undo category change
            </button>
          )}
          {selected.size > 0 ? (
            <>
              <span className="muted" style={{ fontSize: 13 }}>
                {selected.size} selected
              </span>
              <CategorySelect cats={categories} value="" label="Set category for selected" placeholder="Set category…" onChange={async (c) => (await run(api.bulkCategory(ids, c))) && setCanUndo(true)} />
              {newTrip == null ? (
                <select
                  className="select"
                  aria-label="Add selected to a trip"
                  value=""
                  onChange={(e) => {
                    const v = e.target.value
                    if (v === "new") setNewTrip("")
                    else if (v === "remove") run(api.removeFromTrip(ids))
                    else if (v) run(api.addToTrip(Number(v), ids))
                  }}
                >
                  <option value="">Add to trip…</option>
                  <option value="new">+ New trip from these</option>
                  {trips.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.name}
                    </option>
                  ))}
                  {inTrip && <option value="remove">Remove from trip</option>}
                </select>
              ) : (
                <form
                  className="inline-form"
                  onSubmit={async (e) => {
                    e.preventDefault()
                    const picked = shown.filter((r) => selected.has(r.id)).map((r) => r.date).sort()
                    if (await run(api.createTrip({ name: newTrip, start_date: picked[0], end_date: picked[picked.length - 1], ids }))) setNewTrip(null)
                  }}
                >
                  <input className="input" autoFocus placeholder="Trip name" aria-label="Trip name" value={newTrip} onChange={(e) => setNewTrip(e.target.value)} />
                  <button className="btn-accent" disabled={!newTrip.trim()}>
                    Create
                  </button>
                  <button type="button" className="btn-ghost" onClick={() => setNewTrip(null)}>
                    Cancel
                  </button>
                </form>
              )}
            </>
          ) : (
            <>
              <select className="select" aria-label="Category" value={category} disabled={show === "review"} onChange={(e) => setCategory(e.target.value)}>
                <option value="">All categories</option>
                <option value="none">Uncategorized</option>
                {categories.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                    {c.archived ? " (archived)" : ""}
                  </option>
                ))}
              </select>
              <select className="select" aria-label="Account" value={account} onChange={(e) => setAccount(e.target.value)}>
                <option value="">All accounts</option>
                {accounts.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name}
                  </option>
                ))}
              </select>
            </>
          )}
          {full && selected.size === 0 && (
            <a href="#/rules" title="Rules that categorize new transactions for you" style={{ fontSize: 13, padding: "0 4px" }}>
              Autosort
            </a>
          )}
          {!full && (
            <a href="#/transactions" style={{ fontSize: 13, padding: "0 4px" }}>
              See all
            </a>
          )}
        </div>
      </div>
      <div className="tx-scroll">
        <table className="tx tx-list">
          <thead>
            <tr>
              <th scope="col" style={{ width: "4%" }}>
                <input type="checkbox" aria-label="Select all" checked={allChecked} onChange={() => setSelected(allChecked ? new Set() : new Set(shown.map((r) => r.id)))} />
              </th>
              <th scope="col" style={{ width: "9%" }}>Date</th>
              <th scope="col" style={{ width: "33%" }}>Merchant</th>
              <th scope="col" style={{ width: "20%" }}>Category</th>
              <th scope="col" style={{ width: "20%" }}>Account</th>
              <th scope="col" className="r" style={{ width: "14%" }}>
                Amount
              </th>
            </tr>
          </thead>
          <tbody>
            {shown.map((t, i) => (
              <tr key={t.id} className={[openId === t.id ? "open" : "", t.pending ? "is-pending" : ""].join(" ").trim() || undefined} onClick={(e) => (e.target as HTMLElement).closest("input, button") || setOpenId(t.id)}>
                <td>
                  <input type="checkbox" aria-label={`Select ${t.title}`} checked={selected.has(t.id)} onChange={(e) => pick(i, (e.nativeEvent as MouseEvent).shiftKey)} />
                </td>
                <td className="muted">{cap(shortDate(t.date))}</td>
                <td>
                  <div className="merchant">
                    <button className="link-btn" onClick={() => setOpenId(t.id)}>
                      {t.title}
                    </button>
                    <PendingTag pending={t.pending} />
                    {t.trip_name && <span className="trip-tag">{t.trip_name}</span>}
                  </div>
                  {t.description !== t.title && <div className="raw">{t.description}</div>}
                </td>
                <td>
                  <CategoryPill t={t} cats={categories} />
                </td>
                <td style={{ color: "var(--text-2)" }}>
                  {t.account}
                  {t.institution && <div className="raw">{t.institution}</div>}
                </td>
                <td className={`r num ${t.amount_cents > 0 ? "good" : ""}`} style={t.amount_cents > 0 ? { fontWeight: 600 } : undefined}>
                  {signed(t.amount_cents, money)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {error && <div className="empty bad">Couldn't load transactions: {error}</div>}
        {rows && shown.length === 0 && <div className="empty">{show === "review" ? "Nothing to review" : "No transactions match"}</div>}
        {!rows && !error && <div className="empty">Loading…</div>}
      </div>
      {meta && (full ? meta.more : meta.count > shown.length) && (
        <div className="tx-foot">
          <span>
            Showing {shown.length} of {meta.count.toLocaleString()}
          </span>
          {full ? (
            <button className="btn-outline" onClick={() => setPages((p) => p + 1)}>
              Load more
            </button>
          ) : (
            <a href="#/transactions">Open full list</a>
          )}
        </div>
      )}
      {open && <TxnPanel t={open} categories={categories} trips={trips} onClose={() => setOpenId(null)} run={run} />}
    </section>
  )
}
