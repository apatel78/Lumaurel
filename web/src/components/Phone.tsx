// What a phone gets instead of a squeezed desktop page: rows grouped by day, and sheets that rise from the bottom.
import { useEffect, useRef, useSyncExternalStore, type ReactNode } from "react"
import type { Category, Txn } from "../api"
import { useCloseOnBack } from "../back"
import { categoryColor, parseDate, txnDate } from "../format"

const query = typeof window !== "undefined" && window.matchMedia ? window.matchMedia("(max-width: 640px)") : null

/** Whether the screen is as narrow as a phone's; the same width the styles switch at. */
export const usePhone = () =>
  useSyncExternalStore(
    (changed) => {
      query?.addEventListener("change", changed)
      return () => query?.removeEventListener("change", changed)
    },
    () => !!query?.matches,
  )

/** A card that rises from the bottom of the screen, over the page. A tap outside or Escape closes it. */
export function Sheet({ title, onClose, foot, children }: { title: string; onClose: () => void; /** Always in view, under what scrolls. */ foot?: ReactNode; children: ReactNode }) {
  const box = useRef<HTMLDialogElement>(null)
  useCloseOnBack(onClose)
  useEffect(() => {
    const el = box.current!
    const opener = document.activeElement as HTMLElement | null
    el.showModal?.()
    const { overflow } = document.documentElement.style
    document.documentElement.style.overflow = "hidden"
    return () => {
      document.documentElement.style.overflow = overflow
      setTimeout(() => opener?.isConnected && document.activeElement === document.body && opener.focus())
    }
  }, [])
  return (
    <dialog
      ref={box}
      className="sheet"
      aria-label={title}
      onCancel={(e) => {
        if (e.target !== e.currentTarget) return
        e.preventDefault()
        onClose()
      }}
      onClick={(e) => e.target === e.currentTarget && onClose()}
    >
      <div className="sheet-in">
        <div className="sheet-head">
          <h2>{title}</h2>
          <button type="button" className="icon-btn" aria-label="Close" onClick={onClose}>
            ✕
          </button>
        </div>
        <div className="sheet-body">{children}</div>
        {foot && <div className="sheet-foot">{foot}</div>}
      </div>
    </dialog>
  )
}

/** A form that's a card in the page on a computer and a sheet on a phone. */
export function FormCard({ title, onClose, children }: { title: string; onClose: () => void; children: ReactNode }) {
  return usePhone() ? (
    <Sheet title={title} onClose={onClose}>
      {children}
    </Sheet>
  ) : (
    <section className="card">
      <h2>{title}</h2>
      {children}
    </section>
  )
}

function dayName(iso: string): string {
  const day = parseDate(iso)
  const now = new Date()
  const ago = Math.round((+new Date(now.getFullYear(), now.getMonth(), now.getDate()) - +day) / 864e5)
  if (ago === 0) return "Today"
  if (ago === 1) return "Yesterday"
  const name = txnDate(iso)
  return ago > 1 && ago < 7 ? `${day.toLocaleDateString("en-US", { weekday: "long" })}, ${name}` : name
}

interface RowsProps<T extends Txn> {
  rows: T[]
  cats: Category[]
  onOpen: (id: string) => void
  amount: (t: T) => { tone: string; text: ReactNode }
  /** After the category: the account, where the page isn't about one. */
  where?: (t: T) => string | null | undefined
  /** The category this page is about, which isn't repeated on each row. */
  about?: number
  /** Rows can be ticked: a tap ticks instead of opening. */
  picking?: { picked: Set<string>; toggle: (id: string) => void }
  action?: (t: T) => ReactNode
  /** On a trip's own page its name isn't repeated on each row. */
  untripped?: boolean
}

/** Transactions on a phone: a heading per day, then what it was, how it's filed and how much. */
export function PhoneRows<T extends Txn>({ rows, cats, onOpen, amount, where, about, picking, action, untripped }: RowsProps<T>) {
  const days: { date: string; rows: T[] }[] = []
  for (const t of rows) {
    const last = days[days.length - 1]
    if (last?.date === t.date) last.rows.push(t)
    else days.push({ date: t.date, rows: [t] })
  }
  return (
    <div className="prows">
      {days.map((d, i) => (
        <section key={`${d.date}-${i}`}>
          <h3>{dayName(d.date)}</h3>
          <ul>
            {d.rows.map((t) => {
              const c = cats.find((x) => x.id === t.category_id)
              const { tone, text } = amount(t)
              const filed = t.split_count > 0 ? `Split in ${t.split_count}` : c ? (c.id === about ? null : c.name) : t.kind === "investment" && !t.needs_review ? "Trade" : null
              const also = t.split_count > 0 ? 0 : (t.also_category_ids?.length ?? 0)
              const ticked = !!picking?.picked.has(t.id)
              return (
                <li key={t.id} className={[t.pending ? "is-pending" : "", ticked ? "ticked" : ""].join(" ").trim() || undefined}>
                  <button type="button" className="prow" role={picking ? "checkbox" : undefined} aria-checked={picking ? ticked : undefined} onClick={() => (picking ? picking.toggle(t.id) : onOpen(t.id))}>
                    <span className={picking ? "prow-mark tick" : "prow-mark"} style={!picking && c && !c.icon ? { background: `${categoryColor(c)}26`, color: categoryColor(c) } : undefined} aria-hidden="true">
                      {picking ? (ticked ? "✓" : "") : (c?.icon ?? (c ? <span className="dot" style={{ background: categoryColor(c) }} /> : (t.title.match(/[\p{L}\p{N}]/u)?.[0] ?? "?").toUpperCase()))}
                    </span>
                    <span className="prow-what">
                      <span className="t">{t.title}</span>
                      <span className="s">
                        {!c && !t.split_count && (t.kind !== "investment" || t.needs_review) && <span className={t.needs_review ? "warn-text" : undefined}>{t.needs_review ? "Choose category" : "No category"}</span>}
                        {[filed && (also ? `${filed} +${also}` : filed), where?.(t)].filter(Boolean).map((s, k) => (
                          <span key={k}>{s}</span>
                        ))}
                        {t.trip_name && !untripped && <span className="trip-text">{t.trip_name}</span>}
                      </span>
                    </span>
                    <span className={`num prow-amt ${tone}`}>
                      {text}
                      {t.pending && <span className="s">Pending</span>}
                    </span>
                  </button>
                  {action?.(t)}
                </li>
              )
            })}
          </ul>
        </section>
      ))}
    </div>
  )
}
