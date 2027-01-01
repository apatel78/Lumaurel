import { useEffect, useState } from "react"
import type { Overview, Series } from "../api"
import { addMonths, money, nameTab, parseDate, pct, within } from "../format"
import { INext, IPrev } from "./Icons"

/** ‹ December 2026 › — never past the current month. */
export function MonthSwitch({ monthKey, label, current, onChange }: { monthKey: string; label: string; current: boolean; onChange: (key: string | undefined) => void }) {
  return (
    <div className="month-switch">
      <button className="icon-btn" aria-label="Previous month" onClick={() => onChange(addMonths(monthKey, -1))}>
        <IPrev />
      </button>
      <span>{label}</span>
      <button className="icon-btn" aria-label="Next month" aria-disabled={current} onClick={() => !current && onChange(addMonths(monthKey, 1))}>
        <INext />
      </button>
    </div>
  )
}

/** One bar per month; the selected month is highlighted and bars are clickable. */
export function MonthBars({ points, selected, onPick, color = "var(--accent)", label, solid }: { /** Every bar in color, when no month is the chosen one. */ solid?: boolean; points: Series; selected?: string; onPick?: (key: string) => void; color?: string; label: string }) {
  const [hover, setHover] = useState<number | null>(null)
  const max = Math.max(1, ...points.map((p) => p[1]))
  const shown = hover ?? points.findIndex((p) => p[0].slice(0, 7) === selected)
  return (
    <div className="mbars" role="img" aria-label={`${label}: ${points.map((p) => `${parseDate(p[0]).toLocaleDateString("en-US", { month: "short" })} ${money(p[1])}`).join(", ")}`}>
      {points.map((p, i) => {
        const key = p[0].slice(0, 7)
        const on = key === selected
        return (
          <button
            key={p[0]}
            className={`mbar ${on ? "on" : ""}`}
            aria-hidden="true"
            tabIndex={-1}
            onMouseEnter={() => setHover(i)}
            onMouseLeave={() => setHover(null)}
            onClick={() => onPick?.(key)}
            style={{ cursor: onPick ? "pointer" : "default" }}
          >
            <span className="tip num">{i === shown ? money(p[1]) : ""}</span>
            {/* The bar's share of the space between its number and its letter */}
            <span className="col-box">
              <span className="col" style={{ height: `${Math.max(0, (p[1] / max) * 100)}%`, background: solid || on || i === hover ? color : undefined }} />
            </span>
            <span className="lbl">{parseDate(p[0]).toLocaleDateString("en-US", { month: "short" })}</span>
          </button>
        )
      })}
    </div>
  )
}

/** `rate` is the same figure as a percentage (0.05 = 5%), in a small pill in the card's corner. */
/** A top card. The pill takes the value's colour, or `rateTone` when the value itself is plain. */
export function Stat({ label, value, sub, tone, rate, rateTone = tone, rateTitle }: { /** What the percentage is of, on hover. */ rateTitle?: string; label: string; value: React.ReactNode; sub?: React.ReactNode; tone?: "good" | "bad"; rate?: number | null; rateTone?: "good" | "bad" }) {
  return (
    <div className="kpi">
      <span className="label">{label}</span>
      {rate != null && <span title={rateTitle} className={`rate num ${pct(rate) === "0.0%" ? "" : (rateTone ?? "")}`}>{pct(rate)}</span>}
      <span className={`value num ${tone ?? ""} ${typeof value === "string" && value.length > 11 ? "long" : ""}`}>{value}</span>
      {sub != null && <span className="sub">{sub}</span>}
    </div>
  )
}

/** Steps through years, newest first in the list. */
export function YearSwitch({ year, years, onPick }: { year: number; years: number[]; onPick: (y: number) => void }) {
  const now = years.indexOf(year)
  return (
    <div className="month-switch">
      <button type="button" className="icon-btn" aria-label="Previous year" aria-disabled={now < 0 || now >= years.length - 1} onClick={() => now >= 0 && now < years.length - 1 && onPick(years[now + 1])}>
        <IPrev />
      </button>
      <span>{year}</span>
      <button type="button" className="icon-btn" aria-label="Next year" aria-disabled={now <= 0} onClick={() => now > 0 && onPick(years[now - 1])}>
        <INext />
      </button>
    </div>
  )
}

/** The arrow back to a parent page, top left of the header. No text, just the arrow. */
export function BackLink({ href, label }: { href: string; label: string }) {
  return (
    <a href={href} className="icon-btn back-link" aria-label={label} title={label}>
      <svg width={18} height={18} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <path d="M15 6l-6 6 6 6" />
      </svg>
    </a>
  )
}

export function PageHead({ title, sub, children, back }: { title: string; sub?: React.ReactNode; children?: React.ReactNode; back?: { href: string; label: string } }) {
  useEffect(() => nameTab(title), [title])
  return (
    <header className="head">
      <div className="head-left">
        {back && <BackLink href={back.href} label={`Back to ${back.label}`} />}
        <h1>{title}</h1>
        {sub && <span className="muted">{sub}</span>}
      </div>
      {children && <div className="head-right">{children}</div>}
    </header>
  )
}

/** How current the balances are, when nothing is behind. For phones: the sidebar that says this is a tap away under More. */
export function Fresh({ o }: { o: Pick<Overview, "accounts" | "attention" | "last_sync_label"> }) {
  const linked = o.accounts.some((a) => !a.is_manual && a.connected !== false)
  if (!linked || o.attention?.length || !/^(Today|Yesterday)/.test(o.last_sync_label)) return null
  return <p className="fresh">Balances updated {within(o.last_sync_label)}</p>
}

export function Loading() {
  return (
    <>
      <div className="skeleton" style={{ height: 40, width: 320 }} />
      <div className="skeleton" style={{ height: 110 }} />
      <div className="skeleton" style={{ height: 300 }} />
    </>
  )
}

export function Failed({ error, retry }: { error: string; retry: () => void }) {
  // Trying again can't bring back what isn't there.
  if (/^(404|400)\b/.test(error))
    return (
      <div className="card failed" role="alert">
        <span>This isn't here. It may have been deleted, or the address is wrong.</span>
        <a className="btn-outline" href={location.hash.replace(/^(#\/[^/?]+).*$/, "$1") || "#/"}>
          Go to the list
        </a>
      </div>
    )
  return (
    <div className="card failed" role="alert">
      <span className="bad">Couldn't load this: {error}</span>
      <button type="button" className="btn-outline" onClick={retry}>
        Try again
      </button>
    </div>
  )
}

export const PERIODS = ["1M", "3M", "YTD", "1Y", "ALL"]

/** For a form that replaces or follows the button that opened it: when it closes, focus
 *  goes back to that button, so keyboard users don't lose their place. */
export function useReturnFocus() {
  // Read while first drawing, before the form's own field takes the focus.
  const [opener] = useState(() => document.activeElement as HTMLElement | null)
  // A button drawn again is known by its data-return, else its name, else its text: many rows can have a "Set a limit".
  const nameOf = (e: Element | null) => e?.getAttribute("data-return") ?? e?.getAttribute("aria-label") ?? e?.textContent?.trim()
  const [label] = useState(() => nameOf(opener))
  useEffect(
    () => () => {
      setTimeout(() => {
        if (!opener || opener === document.body || (document.activeElement && document.activeElement !== document.body)) return
        const again = opener.isConnected ? opener : [...document.querySelectorAll<HTMLElement>(opener.tagName)].find((e) => nameOf(e) === label)
        again?.focus()
      })
    },
    [opener, label],
  )
}

/** What was spent, on one scale with the bars around it. A limit is the gray track, so a full track is a used-up limit. */
export function SpendBar({ spent, limit, max, color, pace, over = limit != null && spent > limit }: { spent: number; limit: number | null; max: number; color: string; /** Red. */ over?: boolean; /** How far through the month it is, 0 to 1. */ pace?: number | null }) {
  const wide = (cents: number) => `${Math.min(100, Math.max(0, (cents / max) * 100))}%`
  return (
    <div className="spend-bar">
      {limit != null && <div className="track" style={{ width: wide(limit) }} />}
      {spent > 0 && <div style={{ width: wide(spent), minWidth: 4, background: over ? "var(--bad)" : color }} />}
      {limit != null && pace != null && <span className="pace" style={{ left: wide(limit * pace) }} title="Where you'd be at an even pace" />}
    </div>
  )
}

/** A few options shown as tappable chips, instead of a dropdown. */
export function Chips<T extends string>({ value, options, onChange, label }: { value: T | ""; options: { key: T; label: string }[]; onChange: (key: T) => void; label: string }) {
  // One Tab stop for the group; the arrow keys move the choice, like the browser's own radio buttons.
  const at = Math.max(0, options.findIndex((o) => o.key === value))
  const step = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const n = options.length
    const from = [...e.currentTarget.children].indexOf(document.activeElement as Element)
    const to = { ArrowRight: from + 1, ArrowDown: from + 1, ArrowLeft: from - 1, ArrowUp: from - 1, Home: 0, End: n - 1 }[e.key]
    if (to == null || from < 0) return
    e.preventDefault()
    const next = (to + n) % n
    ;(e.currentTarget.children[next] as HTMLElement).focus()
    onChange(options[next].key)
  }
  return (
    <div className="chips" role="radiogroup" aria-label={label} onKeyDown={step}>
      {options.map((o, i) => (
        <button type="button" key={o.key} role="radio" aria-checked={value === o.key} tabIndex={i === at ? 0 : -1} className="chip-choice" onClick={() => onChange(o.key)}>
          {o.label}
        </button>
      ))}
    </div>
  )
}

/** Marks a charge the bank hasn't settled yet: it can still change amount or disappear. */
export function PendingTag({ pending }: { pending: boolean }) {
  return pending ? (
    <span className="pending-tag warn-tag" title="Not settled yet. The amount can still change">
      Pending
    </span>
  ) : null
}
