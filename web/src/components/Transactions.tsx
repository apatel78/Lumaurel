import { ReviewByMerchant } from "./ReviewByMerchant"
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import { CategoryMark } from "./CategoryMark"
import { listed, parentsOf } from "../categories"
import { CategorySelect } from "./CategorySelect"
import { api, type Account, type Category, type Msg, type Trip, type Txn, type TxnPage } from "../api"
import { money, signed, txnDate } from "../format"
import { AddTransaction } from "./AddTransaction"
import { TxnPanel, useOpenRow } from "./TxnPanel"
import { Failed, PendingTag, Stat } from "./Bits"
import { FoldHead, useCollapsed } from "./Fold"
import { setAddress } from "../back"
import { PhoneRows, Sheet, usePhone } from "./Phone"
import { AccountFilter, AmountFilter, CategoryFilter, DateFilter, TypeFilter, type When, amountsIn, categoriesIn, hiddenIn, rangesOf } from "./FilterMenu"

type Show = "all" | "review" | "pending" | "trades"

interface Props {
  accounts: Account[]
  categories: Category[]
  uncategorized: number
  query: string
  /** Empties the search box in the page's header. */
  onClearSearch?: () => void
  /** Bumped by the parent to make this re-fetch (after a sync, say). */
  version: number
  onChanged: (message: string, failed?: boolean, undo?: Msg["undo"]) => void
  /** The full Transactions page: more rows, paging. The Overview shows a short list. */
  full?: boolean
  today?: string
}

export function CategoryPill({ t, cats }: { t: Txn; cats: Category[] }) {
  const cat = cats.find((c) => c.id === t.category_id)
  if (t.split_count > 0) return <span className="pill">Split · {t.split_count}</span>
  // A buy or sell isn't spending, so it has no category to miss.
  if (!cat && t.kind === "investment" && !t.needs_review) return null
  if (!cat) return <span className="pill-empty">{t.needs_review ? "Choose category" : "No category"}</span>
  const also = cats.filter((c) => t.also_category_ids?.includes(c.id)).map((c) => c.name)
  const parents = parentsOf(cat, cats).map((p) => p.name)
  return (
    <>
      <span className="pill" title={parents.length ? `Counts in ${listed(parents)} too` : undefined}>
        <CategoryMark c={cat} />
        <span className="pill-name">{cat.name}</span>
      </span>
      {also.length > 0 && (
        <span className="pill pill-more" title={`Also in ${also.join(", ")}`} aria-label={`Also in ${also.join(", ")}`} role="img">
          +{also.length}
        </span>
      )}
    </>
  )
}

const amountOf = (t: Txn) => ({ tone: t.amount_cents > 0 ? "good" : "", text: signed(t.amount_cents) })

const iso = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`

/** The first and last day a date choice means. */
export function datesOf(w: When, now = new Date()): { from?: string; to?: string } {
  const [y, m, d] = [now.getFullYear(), now.getMonth(), now.getDate()]
  switch (w.key) {
    case "month": return { from: iso(new Date(y, m, 1)) }
    case "last": return { from: iso(new Date(y, m - 1, 1)), to: iso(new Date(y, m, 0)) }
    case "90": return { from: iso(new Date(y, m, d - 89)) }
    case "year": return { from: iso(new Date(y, 0, 1)) }
    case "custom": return { from: w.from || undefined, to: w.to || undefined }
    default: return {}
  }
}

const WHENS = ["month", "last", "90", "year"]
type Mode = "merchant" | "one" | "ignored"

/** The filters an address like #/transactions?account=…&from=… opens with. */
function filtersIn(p: URLSearchParams) {
  const get = (k: string) => p.get(k) || undefined
  const none = p.get("category") === "none"
  const show = p.get("show")
  const [from, to] = [get("from"), get("to")]
  return {
    show: (show === "pending" || show === "trades" ? show : none && show !== "all" ? "review" : "all") as Show,
    category: none && show !== "all" ? [] : categoriesIn(p.get("category")),
    account: (p.get("account") ?? "").split(".").filter(Boolean),
    hidden: hiddenIn(p.get("hide")),
    // Opened from a figure on Spending or Income: only what that counts, so the list adds up to it.
    counts: (["spending", "income"] as const).find((c) => c === p.get("counts")),
    when: (from || to ? { key: "custom", from, to } : { key: WHENS.find((w) => w === p.get("when")) ?? "" }) as When,
    amount: amountsIn(p),
    mode: ((["one", "ignored"] as const).find((m) => m === p.get("review")) ?? "merchant") as Mode,
  }
}

/** The address for these filters, so Back, a reload or a bookmark brings them back. */
function addressOf(f: ReturnType<typeof filtersIn>, q: string) {
  const p = new URLSearchParams()
  const put = (k: string, v?: string) => v && p.set(k, v)
  put("q", q)
  put("account", f.account.join("."))
  const category = f.category.join(".")
  put("category", f.show === "review" ? "none" : category)
  put("show", f.show === "review" || (f.show === "all" && category !== "none") ? undefined : f.show)
  if (f.show === "review" && f.mode !== "merchant") put("review", f.mode)
  put("hide", f.hidden.join("."))
  put("counts", f.counts)
  if (f.when.key === "custom") {
    put("from", f.when.from)
    put("to", f.when.to)
  } else put("when", f.when.key)
  put("amount", f.amount.keys.filter((k) => k !== "custom").join("."))
  if (f.amount.keys.includes("custom")) {
    put("min", f.amount.min?.trim())
    put("max", f.amount.max?.trim())
  }
  return `#/transactions${p.size ? `?${p}` : ""}`
}

export function Transactions({ accounts, categories, uncategorized, query, onClearSearch, version, onChanged, full, today }: Props) {
  // #/transactions?account=…&category=none links open the list already filtered.
  const [initial] = useState(() => filtersIn(new URLSearchParams(full ? location.hash.split("?")[1] : "")))
  // Only the Overview card folds; the full page is nothing but this list.
  const { isShut, toggle: fold } = useCollapsed()
  const shut = !full && isShut("ov-transactions")
  const [show, setShow] = useState<Show>(initial.show)
  const [category, setCategory] = useState(initial.category)
  const [account, setAccount] = useState(initial.account)
  const [counts, setCounts] = useState(initial.counts)
  const [when, setWhen] = useState<When>(initial.when)
  const [amount, setAmount] = useState(initial.amount)
  // Types you left out (transfers, say). To review and Trades are each one kind of thing already.
  const [hidden, setHidden] = useState(initial.hidden)
  const typed = show === "all" || show === "pending"
  const [adding, setAdding] = useState(false)
  // To review, on the full page: a merchant at a time, or one by one.
  const [mode, setMode] = useState<Mode>(initial.mode)
  const merchants = !!full && show === "review" && mode !== "one"
  // Buys and sells would bury your spending, so they stay under Trades unless you're looking for them.
  // A closed account isn't in the list; everything in it shows.
  const investing = account.some((id) => {
    const a = accounts.find((a) => a.id === id)
    return !a || ["investments", "hsa"].includes(a.group)
  })
  const hideTrades = show === "all" && !investing && !query.trim()
  // Trades can only be left out while they can be in the list.
  const leftOut = useMemo(() => (hideTrades ? hidden.filter((k) => k !== "investment") : hidden), [hidden, hideTrades])
  const [pages, setPages] = useState(1)
  const [rows, setRows] = useState<Txn[] | null>(null)
  const [meta, setMeta] = useState<Omit<TxnPage, "rows"> | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [reload, setReload] = useState(0)
  const [open, setOpenId] = useOpenRow(rows)
  const openId = open?.id ?? null
  const [trips, setTrips] = useState<Trip[]>([])
  const [newTrip, setNewTrip] = useState<string | null>(null)

  const params = useMemo(
    () => ({
      q: query.trim() || undefined,
      category: show === "review" ? "review" : category.join(",") || undefined,
      status: show === "pending" ? "pending" : undefined,
      account: account.join(",") || undefined,
      kind: show === "trades" ? "investment" : undefined,
      trades: hideTrades ? "hide" : undefined,
      hide: (typed && leftOut.join(",")) || undefined,
      counts,
      amounts: rangesOf(amount),
      ...datesOf(when),
    }),
    [query, show, category, account, hideTrades, typed, leftOut, counts, when, amount],
  )

  // Kept in the address: opening an account and coming Back finds the same list.
  const hash = addressOf({ show, category, account, hidden: leftOut, counts, when, amount, mode }, query.trim())
  useEffect(() => {
    if (!full) return
    if (hash === location.hash) return
    setAddress(hash)
    window.lumaurelTrail?.record()
  }, [full, hash])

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
        setMeta({ more: last.more, count: last.count, inflow_cents: last.inflow_cents, outflow_cents: last.outflow_cents, elsewhere: last.elsewhere })
      })
      .catch((e: Error) => live && setError(e.message))
    return () => {
      live = false
    }
  }, [params, version, reload, pages])
  useEffect(() => (setSelected(new Set()), setPicking(false)), [params])
  useEffect(() => {
    api.trips().then((t) => setTrips(t.trips), () => {})
  }, [version, reload])

  const phone = usePhone()
  // Overview on a phone: just the latest. The rest, with its tabs and filters, is a tap away.
  const brief = phone && !full && !query.trim()
  const shown = full ? (rows ?? []) : (rows ?? []).slice(0, brief ? 5 : 25)
  // A phone shows tick boxes only once you ask for them.
  const [picking, setPicking] = useState(false)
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

  const run = async (p: Promise<Msg>) => {
    try {
      const r = await p
      onChanged(r.message, false, r.undo)
      setSelected(new Set())
      setPicking(false)
      setReload((n) => n + 1)
      return true
    } catch (e) {
      onChanged((e as Error).message, true)
      return false
    }
  }

  // How many of the menus leave something out, and everything back to the start.
  const active = [when.key, amount.keys.length, typed && leftOut.length, show !== "review" && category.length, account.length].filter(Boolean).length
  const filtered = active > 0 || !!counts || !!query.trim()
  const clear = () => {
    setWhen({ key: "" })
    setAmount({ keys: [] })
    setHidden([])
    setCategory([])
    setAccount([])
    setCounts(undefined)
    onClearSearch?.()
  }
  // A phone keeps the menus behind one button.
  const [menus, setMenus] = useState(false)

  // Picking rows swaps the menus for shorter ones; the head keeps its height so the list doesn't move under your finger.
  const head = useRef<HTMLDivElement>(null)
  const headHeight = useRef<number | undefined>(undefined)
  useLayoutEffect(() => {
    if (!selected.size && head.current && window.innerWidth > 640) headHeight.current = head.current.offsetHeight
  })

  const ids = [...selected]
  const net = meta ? meta.inflow_cents + meta.outflow_cents : 0
  const inTrip = shown.some((r) => selected.has(r.id) && r.trip_id != null)

  const bulk = (
    <>
              <CategorySelect cats={categories} value="" label="Set category for selected" placeholder="Set category…" onChange={(c) => c != null && run(api.bulkCategory(ids, c))} />
              {show === "review" && (
                <button className="btn-outline" title="Leave without a category and stop asking" onClick={() => run(api.ignoreReview(ids, false))}>
                  Ignore
                </button>
              )}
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
  )
  // The ignored ones are listed by merchant, which these filters don't say.
  const canExport = !!meta?.count && !(merchants && mode === "ignored")
  const filters = (
    <>
              <DateFilter value={when} onChange={setWhen} />
              {full && <AmountFilter value={amount} onChange={setAmount} />}
              {full && <TypeFilter hidden={hidden} onChange={setHidden} trades={!hideTrades} disabled={!typed} />}
              <CategoryFilter cats={categories} picked={category} onChange={setCategory} disabled={show === "review"} />
              <AccountFilter accounts={accounts} picked={account} onChange={setAccount} missing={shown[0]?.account} />
              {full && (
                <a href="#/rules" className="btn-outline small-only">
                  Autocategorize
                </a>
              )}
              {full && canExport && (
                <a href={api.exportUrl(params)} className="btn-outline small-only">
                  Export
                </a>
              )}
            </>
  )
  const count = meta ? `${meta.count.toLocaleString()} transaction${meta.count === 1 ? "" : "s"}` : "Transactions"

  if (brief)
    return (
      <section className="card">
        <div className="card-head">
          <h2>Latest transactions</h2>
          <a href="#/transactions">See all</a>
        </div>
        {error && <Failed error={error} retry={() => setReload((n) => n + 1)} />}
        {!rows && !error && <div className="empty">Loading…</div>}
        {rows && !rows.length && <div className="empty">No transactions yet</div>}
        <PhoneRows rows={shown} cats={categories} onOpen={setOpenId} amount={amountOf} where={(t) => t.account} />
        {uncategorized > 0 && (
          <a className="btn-outline" href="#/transactions?category=none">
            Review {uncategorized.toLocaleString()} uncategorized
          </a>
        )}
      {open && <TxnPanel t={open} categories={categories} trips={trips} onClose={() => setOpenId(null)} run={run} />}
      </section>
    )

  return (
    <>
    {/* What's listed adds up to these. The ones you ignored come without totals. */}
    {full && !phone && !(merchants && mode === "ignored") && (
      <div className="kpis">
        <Stat label="In" value={meta ? money(meta.inflow_cents) : "—"} tone={meta?.inflow_cents ? "good" : undefined} />
        <Stat label="Out" value={meta ? money(Math.abs(meta.outflow_cents)) : "—"} />
        <Stat label="Net" value={meta ? signed(net) : "—"} tone={!meta || !net ? undefined : net > 0 ? "good" : "bad"} sub={typed && !leftOut.includes("transfer") ? "Includes transfers" : undefined} />
      </div>
    )}
    {adding && <AddTransaction accounts={accounts} categories={categories} today={today ?? iso(new Date())} run={run} onDone={() => setAdding(false)} />}
    <section className="tx-card">
      <div ref={head} style={selected.size && window.innerWidth > 640 ? { minHeight: headHeight.current } : undefined} className={`tx-head${full ? " two" : ""}${selected.size ? " selecting" : ""}`}>
        <div>
          {full ? (
            <h2><span role="status">{selected.size && !phone ? `${selected.size} selected` : merchants && mode === "ignored" ? "Ignored" : meta ? `${meta.count.toLocaleString()} transaction${meta.count === 1 ? "" : "s"}` : "Transactions"}</span></h2>
          ) : (
            <FoldHead title={selected.size && !phone ? `${selected.size} selected` : query.trim() ? count : "Transactions"} shut={shut} onToggle={() => fold("ov-transactions")} />
          )}
          {!shut && (
          <div className="seg" role="group" aria-label="Show">
            <button aria-pressed={show === "all"} title={hideTrades ? "Everything except trades" : undefined} onClick={() => setShow("all")}>
              All
            </button>
            <button aria-pressed={show === "review"} onClick={() => setShow("review")}>
              To review {uncategorized > 0 && <span className="badge">{uncategorized.toLocaleString()}</span>}
            </button>
            <button aria-pressed={show === "pending"} onClick={() => setShow("pending")}>
              Pending
            </button>
            <button aria-pressed={show === "trades"} title="Buys, sells and money moved inside investment accounts" onClick={() => setShow("trades")}>
              Trades
            </button>
          </div>
          )}
          {!shut && (
            <div className={full ? "tx-acts" : "tx-acts small-only"}>
              <button className="btn-outline small-only" aria-haspopup="dialog" onClick={() => setMenus(true)}>
                Filters{active > 0 && <span className="badge">{active}</span>}
              </button>
              {full ? (
                <>
                  <a href="#/rules" className="btn-outline wide-only" title="Rules that categorize new transactions for you">
                    Autocategorize
                  </a>
                  {canExport && (
                    <a href={api.exportUrl(params)} className="btn-outline wide-only" title="Download these as a CSV file">
                      Export
                    </a>
                  )}
                  <button className="btn-outline" disabled={adding} onClick={() => setAdding(true)}>
                    <span>Add{!phone && <span className="roomy"> transaction</span>}</span>
                  </button>
                </>
              ) : (
                <a href={hash} className="btn-outline">
                  See all
                </a>
              )}
            </div>
          )}
        </div>
        {!shut && !phone && (
        <div className="tx-filters">
          {selected.size > 0 ? bulk : filters}
          {!full && (
            <a href={hash} className="wide-only" style={{ fontSize: 13, padding: "0 4px" }}>
              See all
            </a>
          )}
        </div>
        )}
      </div>
      {phone && full && !merchants && !!meta?.count && (
        <div className="phone-sum">
          <span className="num">
            <span>{money(meta.inflow_cents)} in</span>
            <span>{money(Math.abs(meta.outflow_cents))} out</span>
          </span>
          {!picking && (
            <button type="button" className="link-btn small" onClick={() => setPicking(true)}>
              Select
            </button>
          )}
        </div>
      )}
      {full && show === "review" && (
        <div className="review-mode">
          <div className="seg" role="group" aria-label="Review">
            <button aria-pressed={mode === "merchant"} onClick={() => setMode("merchant")}>
              By merchant
            </button>
            <button aria-pressed={mode === "one"} onClick={() => setMode("one")}>
              One by one
            </button>
            <button aria-pressed={mode === "ignored"} onClick={() => setMode("ignored")}>
              Ignored
            </button>
          </div>
          {mode === "merchant" && <span className="muted">Pick a category and Save, or Ignore to leave it uncategorized. Open one to leave some out</span>}
          {mode === "ignored" && <span className="muted">Left uncategorized. They still count in your spending</span>}
          {merchants && filtered && (
            <button className="link-btn small" onClick={clear}>
              Clear filters
            </button>
          )}
        </div>
      )}
      {full && !merchants && !!meta?.count && (counts || meta.elsewhere || filtered) && (
        <div className="tx-sums">
          {counts && (
            <span>
              Only what counts as {counts} · <button className="link-btn small" onClick={() => setCounts(undefined)}>Show everything</button>
            </span>
          )}
          {!!meta.elsewhere && <span>{meta.elsewhere === 1 ? "1 is" : `${meta.elsewhere.toLocaleString()} are`} counted under another category</span>}
          {filtered && (
            <button className="link-btn small" onClick={clear}>
              Clear filters
            </button>
          )}
        </div>
      )}
      {shut ? null : merchants ? (
        <ReviewByMerchant
          key={mode}
          filters={params}
          filtered={filtered}
          cats={categories}
          onIgnore={(picked, always) => run(api.ignoreReview(picked, always))}
          onNewOnes={(payee, on) => run(api.ignoreNewOnes(payee, on))}
          onRestore={mode === "ignored" ? (payee) => run(api.restoreReview(payee)) : undefined}
          version={`${version}-${reload}`}
          onSave={(picked, c, always, also) => run(api.bulkCategory(picked, c, always, also))}
        />
      ) : (
      <div className="tx-scroll">
        {phone ? (
          <PhoneRows rows={shown} cats={categories} onOpen={setOpenId} amount={amountOf} where={(t) => t.account} picking={picking ? { picked: selected, toggle } : undefined} />
        ) : (
        <table className="tx tx-list">
          <thead>
            <tr>
              <th scope="col" style={{ width: "4%" }}>
                <label className="pick">
                  <input type="checkbox" aria-label="Select all" checked={allChecked} onChange={() => setSelected(allChecked ? new Set() : new Set(shown.map((r) => r.id)))} />
                </label>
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
              <tr key={t.id} className={[openId === t.id ? "open" : "", t.pending ? "is-pending" : ""].join(" ").trim() || undefined} onClick={(e) => (e.target as HTMLElement).closest("input, button, label") || setOpenId(t.id)}>
                <td>
                  <label className="pick">
                    <input type="checkbox" aria-label={`Select ${t.title}`} checked={selected.has(t.id)} onChange={(e) => pick(i, (e.nativeEvent as MouseEvent).shiftKey)} />
                  </label>
                </td>
                <td className="muted">{txnDate(t.date)}</td>
                <td>
                  <div className="merchant">
                    <button className="link-btn" onClick={() => setOpenId(t.id)}>
                      {t.title}
                    </button>
                    <PendingTag pending={t.pending} />
                    {t.trip_name && <span className="trip-tag">{t.trip_name}</span>}
                  </div>
                  {t.text !== t.title && <div className="raw">{t.text}</div>}
                </td>
                <td>
                  <CategoryPill t={t} cats={categories} />
                </td>
                <td style={{ color: "var(--text-2)" }}>
                  {t.account}
                  {t.institution && <div className="raw">{t.institution}</div>}
                </td>
                <td className={`r num ${t.amount_cents > 0 ? "good" : ""}`} style={t.amount_cents > 0 ? { fontWeight: 600 } : undefined}>
                  {signed(t.amount_cents)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        )}
        {error && <Failed error={error} retry={() => setReload((n) => n + 1)} />}
        {rows && shown.length === 0 && <div className="empty">
          {show === "review" && !filtered ? "Nothing to review" : "No transactions match"}
          {filtered && (
            <>
              {". "}
              <button className="link-btn small" onClick={clear}>
                Clear filters
              </button>
            </>
          )}
        </div>}
        {!rows && !error && <div className="empty">Loading…</div>}
      </div>
      )}
      {!shut && !merchants && meta && (full ? meta.more : meta.count > shown.length) && (
        <div className="tx-foot">
          <span>
            Showing {shown.length} of {meta.count.toLocaleString()}
          </span>
          {full ? (
            <button className="btn-outline" onClick={() => setPages((p) => p + 1)}>
              Load more
            </button>
          ) : null}
        </div>
      )}
      {phone && menus && (
        <Sheet
          title="Filters"
          onClose={() => setMenus(false)}
          foot={
            <>
              <button type="button" className="btn-ghost" disabled={!filtered} onClick={clear}>
                Clear
              </button>
              <button type="button" className="btn-accent" onClick={() => setMenus(false)}>
                {meta && !merchants ? `Show ${count}` : "Done"}
              </button>
            </>
          }
        >
          <div className="tx-filters shown">{filters}</div>
        </Sheet>
      )}
      {phone && picking && (
        <div className="bulk-bar" role="region" aria-label="Selected transactions">
          <div className="bulk-top">
            <span role="status">{selected.size} selected</span>
            <span className="grow" />
            <button type="button" className="link-btn small" onClick={() => setSelected(allChecked ? new Set() : new Set(shown.map((r) => r.id)))}>
              {allChecked ? "Select none" : "Select all"}
            </button>
            <button
              type="button"
              className="link-btn small"
              onClick={() => {
                setPicking(false)
                setSelected(new Set())
              }}
            >
              Done
            </button>
          </div>
          {selected.size > 0 && <div className="bulk-acts">{bulk}</div>}
        </div>
      )}
      {open && <TxnPanel t={open} categories={categories} trips={trips} onClose={() => setOpenId(null)} run={run} />}
    </section>
    </>
  )
}
