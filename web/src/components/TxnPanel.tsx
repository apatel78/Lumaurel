import { useEffect, useRef, useState } from "react"
import { api, type Category, type Msg, type Trip, type Txn } from "../api"
import { useCloseOnBack } from "../back"
import { EditByHand } from "./AddTransaction"
import { PendingTag } from "./Bits"
import { txnDate, money, signed, looksLikeCardPayment } from "../format"
import { SplitEditor } from "./SplitEditor"
import { AlsoNote, AlsoPicker } from "./AlsoPicker"
import { PANEL_CHANGE } from "./Toast"
import { CategorySelect } from "./CategorySelect"
import { TaxYearSection } from "./Contributions"

/**
 * The row whose panel is open. A change can take it out of the list you're on (filed, so no longer To review):
 * it stays open until you close it.
 */
export function useOpenRow(rows: Txn[] | null | undefined): [Txn | null, (id: string | null) => void] {
  const [id, setId] = useState<string | null>(null)
  const [kept, setKept] = useState<Txn | null>(null)
  const here = (id && rows?.find((r) => r.id === id)) || null
  useEffect(() => {
    if (!id || here) return setKept(here)
    let live = true
    api.transactions({ id }).then(
      (p) => live && (p.rows[0] ? setKept(p.rows[0]) : setId(null)),
      () => {},
    )
    return () => {
      live = false
    }
  }, [id, here, rows])
  return [here ?? (kept?.id === id ? kept : null), setId]
}

interface Props {
  t: Txn
  categories: Category[]
  trips: Trip[]
  onClose: () => void
  run: (p: Promise<Msg>) => Promise<boolean>
}

/** Notes that couldn't be saved (the app didn't answer), kept until they are. */
const unsaved = new Map<string, string>()

/** Everything you can change about one transaction: its name, category (once or for good) and trip. */
export function TxnPanel({ t, categories, trips, onClose, run }: Props) {
  const [name, setName] = useState(t.title)
  const [always, setAlways] = useState(false)
  const [splitting, setSplitting] = useState(false)
  const [note, setNote] = useState(unsaved.get(t.id) ?? t.note ?? "")
  const [parts, setParts] = useState<string[]>([])
  useEffect(() => setNote(unsaved.get(t.id) ?? t.note ?? ""), [t.id, t.note])
  // However the panel goes away (✕, Escape, a click beside it, Back), what you typed is saved.
  const typed = useRef({ id: t.id, note, saved: t.note ?? "", name, title: t.title, run })
  typed.current = { id: t.id, note, saved: t.note ?? "", name, title: t.title, run }
  // A name already on its way with one of the buttons.
  const sent = useRef<string | null>(null)
  const rename = (scope: "one" | "merchant") => {
    sent.current = name
    run(api.rename(t.id, name, scope)).then((ok) => ok || (sent.current = null))
  }
  useEffect(() => {
    const save = () => {
      const n = typed.current
      if (n.name.trim() && n.name.trim() !== n.title && n.name !== sent.current) n.run(api.rename(n.id, n.name, "one"))
      if (n.note.trim() !== n.saved.trim()) n.run(api.setNote(n.id, n.note)).then((ok) => void (ok ? unsaved.delete(n.id) : unsaved.set(n.id, n.note)))
    }
    window.addEventListener("pagehide", save)
    return () => {
      window.removeEventListener("pagehide", save)
      save()
    }
  }, [])
  useEffect(() => {
    let live = true
    setParts([])
    if (t.split_count > 0)
      api.splits(t.id).then(
        (s) => live && setParts(s.lines.map((l) => `${categories.find((c) => c.id === l.category_id)?.name ?? "Other"} ${money(Math.abs(l.amount_cents))}`)),
        () => {},
      )
    return () => {
      live = false
    }
  }, [t, categories])
  const merchant = t.merchant || t.description
  useEffect(() => {
    setName(t.title)
    setAlways(false)
  }, [t.id, t.title])
  useEffect(() => setSplitting(false), [t.id])
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose()
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [onClose])

  // A modal dialog keeps the keyboard inside, and hands focus back to the row on close.
  const box = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const d = box.current!
    const opener = document.activeElement as HTMLElement | null
    const row = opener?.closest("tr, li")
    const [list, place] = [row?.parentElement, row ? [...row.parentElement!.children].indexOf(row) : 0]
    if (d.showModal) d.showModal()
    else d.setAttribute("open", "")
    d.focus()
    window.dispatchEvent(new Event(PANEL_CHANGE))
    return () => {
      d.close?.()
      window.dispatchEvent(new Event(PANEL_CHANGE))
      // The dialog is already out of the page here, so hand focus back ourselves: to its row, or the one that took its place.
      setTimeout(() => {
        const next = opener?.isConnected ? opener : list?.isConnected ? list.children[Math.min(place, list.children.length - 1)]?.querySelector<HTMLElement>("button") : null
        next?.focus({ preventScroll: true })
      })
    }
  }, [])

  // Back closes the panel instead of leaving the page.
  useCloseOnBack(onClose)

  const picked = categories.find((c) => c.id === t.category_id)
  const others = categories.filter((c) => t.also_category_ids?.includes(c.id)).map((c) => c.name)
  // A rule files the merchant somewhere else than this one.
  const elsewhere = t.merchant_rule == null ? categories.find((c) => c.id === t.merchant_rule_category) : undefined
  const changed = name.trim() !== t.title
  const renamed = t.display_name != null
  const aliased = t.alias != null

  return (
    <dialog
      ref={box}
      className="panel"
      tabIndex={-1}
      aria-label={`Edit ${t.title}`}
      onCancel={(e) => {
        e.preventDefault()
        onClose()
      }}
      // A click on the dimmed page beside the panel closes it.
      onClick={(e) => {
        const link = (e.target as Element).closest('a[href^="#"]')
        if (link) {
          // Replace the panel's own history entry, or Back would have a step that does nothing.
          e.preventDefault()
          location.replace(link.getAttribute("href")!)
          // A link to the page you're already on would otherwise leave the panel open.
          onClose()
        } else if (e.target === e.currentTarget && e.clientX < e.currentTarget.getBoundingClientRect().left) onClose()
      }}
    >
        <div className="panel-head">
          <div>
            <div className="muted" style={{ fontSize: 12 }}>
              {txnDate(t.date)} · {t.institution ? `${t.institution} · ` : ""}{t.account}
            </div>
            <h2>
              {t.title}
              <PendingTag pending={t.pending} />
            </h2>
          </div>
          <button className="icon-btn" aria-label="Close" onClick={onClose}>
            ✕
          </button>
        </div>
        <div className={`panel-amount num ${t.amount_cents > 0 ? "good" : ""}`}>{signed(t.amount_cents)}</div>
        <div className="raw" style={{ marginBottom: 16 }}>
          {t.by_hand ? "Added by you" : `Bank text: ${t.description}`}
        </div>
        {t.kind !== "transfer" && looksLikeCardPayment(t.description) && (
          <div className="hint" role="status">
            This looks like a card payment. Filed under Transfers, it isn't counted a second time.{" "}
            {categories.some((c) => c.kind === "transfer" && !c.archived) && (
              <button className="link-btn" onClick={() => run(api.setCategory(t.id, categories.find((c) => c.kind === "transfer" && !c.archived)!.id, false))}>
                File as a transfer
              </button>
            )}
          </div>
        )}

        <form
          className="panel-sec"
          onSubmit={(e) => {
            e.preventDefault()
            if (changed && name.trim()) rename("one")
          }}
        >
          <h3>Name</h3>
          <input className="input" aria-label="Name" value={name} maxLength={100} onChange={(e) => setName(e.target.value)} />
          <div className="btn-row">
            <button className="btn-accent" disabled={!changed || !name.trim()}>
              Rename this one
            </button>
            {t.merchant && (
              <button type="button" className="btn-outline" disabled={(!changed && !renamed) || !name.trim() || name.trim() === t.alias} onClick={() => rename("merchant")}>
                Rename every “{merchant}”
              </button>
            )}
          </div>
          {((renamed && !t.by_hand) || aliased) && (
            <div className="hint">
              {renamed && !t.by_hand ? "You renamed this one. " : `Every ${merchant} transaction shows as “${t.alias}”. `}
              <button type="button" className="link-btn" onClick={() => run(api.rename(t.id, "", renamed && !t.by_hand ? "one" : "merchant"))}>
                {t.by_hand ? "Use the name you typed" : "Use the bank's name"}
              </button>
            </div>
          )}
        </form>

        <section className="panel-sec">
          <h3>Category</h3>
          {splitting ? (
            <SplitEditor t={t} categories={categories} onCancel={() => setSplitting(false)} run={(p) => run(p).then((ok) => (ok && setSplitting(false), ok))} />
          ) : t.split_count > 0 ? (
            <div className="hint">
              {parts.length ? `Split: ${parts.join(", ")}.` : `Split across ${t.split_count} categories.`}{" "}
              <button className="link-btn" onClick={() => setSplitting(true)}>
                Edit the split
              </button>
            </div>
          ) : (
            <>
              <CategorySelect
                cats={categories}
                value={t.category_id}
                label="Category"
                none="No category"
                onChange={(c) => {
                  const forGood = c != null && always && !!t.merchant
                  setAlways(false)
                  run(api.setCategory(t.id, c, forGood))
                }}
              />
              <AlsoIn t={t} categories={categories} run={run} />
              {t.merchant && (
                <label className="switch-row">
                  <span>
                    <strong>Always use {picked ? [picked.name, ...others].join(" + ") : "this"}</strong>
                    <span className="muted">
                      {t.merchant_rule != null
                        ? `${merchant} is filed here by a rule`
                        : elsewhere && elsewhere.id === t.category_id
                          ? `A rule files ${merchant} under different other categories. Turn on to change it`
                        : elsewhere
                          ? `A rule files ${merchant} under ${elsewhere.name}. Turn on to change it`
                          : `For every ${merchant}, past ones too`}
                    </span>
                  </span>
                  <span className="switch">
                    <input
                      type="checkbox"
                      role="switch"
                      aria-label={`Always use this category for ${merchant}`}
                      checked={t.merchant_rule != null || always}
                      onChange={(e) => {
                        // With a category already picked it applies right away; without one, to the next pick.
                        if (t.merchant_rule != null) run(api.deleteRule(t.merchant_rule))
                        else if (e.target.checked && t.category_id != null) run(api.setCategory(t.id, t.category_id, true))
                        else setAlways(e.target.checked)
                      }}
                    />
                    <span />
                  </span>
                </label>
              )}
              <div className="panel-links">
                <button className="link-btn" onClick={() => setSplitting(true)}>
                  Split the amount
                </button>
                <a href={`#/rules?${new URLSearchParams({ pattern: t.merchant || t.description, category: String(t.category_id ?? ""), also: (t.also_category_ids ?? []).join(",") })}`}>Make a rule</a>
              </div>
            </>
          )}
        </section>

        {t.amount_cents > 0 && !t.pending && (t.account_type === "retirement" || t.account_type === "hsa") && <TaxYearSection id={t.id} version={t} run={run} />}

        <section className="panel-sec">
          <h3>Trip</h3>
          <select
            className="select"
            aria-label="Trip"
            value={t.trip_id ?? ""}
            onChange={(e) => {
              const v = e.target.value
              run(v ? api.addToTrip(Number(v), [t.id]) : api.removeFromTrip([t.id]))
            }}
          >
            <option value="">Not part of a trip</option>
            {trips.map((x) => (
              <option key={x.id} value={x.id}>
                {x.name}
              </option>
            ))}
          </select>
          {t.trip_id != null && (
            <div className="hint">
              <a href={`#/trips/${t.trip_id}`}>Open {t.trip_name}</a>
            </div>
          )}
        </section>

        <form
          className="panel-sec"
          onSubmit={(e) => {
            e.preventDefault()
            run(api.setNote(t.id, note))
          }}
        >
          <h3>Note</h3>
          <textarea className="input" aria-label="Note" rows={2} maxLength={500} placeholder="What was this for?" value={note} onChange={(e) => setNote(e.target.value)} />
          {note.trim() !== (t.note ?? "") && (
            <div className="btn-row">
              <button className="btn-outline">Save note</button>
            </div>
          )}
        </form>
        {t.by_hand && <EditByHand t={t} run={run} onDeleted={onClose} />}
    </dialog>
  )
}

/** The other categories it's filed under: the ones its rule adds, until you change them here. */
function AlsoIn({ t, categories, run }: Pick<Props, "t" | "categories" | "run">) {
  const main = categories.find((c) => c.id === t.category_id)
  if (!main) return null
  const also = t.also_category_ids ?? []
  return (
    <>
      <AlsoPicker main={main} also={also} categories={categories} onChange={(ids) => run(api.setAlso(t.id, ids))} />
      <AlsoNote main={main} also={also} categories={categories} />
    </>
  )
}

/** The panel for a row on a page that doesn't keep its own list of trips. */
export function RowPanel(props: Omit<Parameters<typeof TxnPanel>[0], "trips">) {
  const [trips, setTrips] = useState<Trip[]>([])
  useEffect(() => {
    api.trips().then((x) => setTrips(x.trips), () => {})
  }, [])
  return <TxnPanel {...props} trips={trips} />
}
