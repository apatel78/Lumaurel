import { useState } from "react"
import type { Series } from "../api"
import { addMonths, compact, dollars, parseDate } from "../format"
import { INext, IPrev } from "./Icons"

/** ‹ December 2026 › — never past the current month. */
export function MonthSwitch({ monthKey, label, current, onChange }: { monthKey: string; label: string; current: boolean; onChange: (key: string | undefined) => void }) {
  return (
    <div className="month-switch">
      <button className="icon-btn" aria-label="Previous month" onClick={() => onChange(addMonths(monthKey, -1))}>
        <IPrev />
      </button>
      <span>{label}</span>
      <button className="icon-btn" aria-label="Next month" disabled={current} onClick={() => onChange(addMonths(monthKey, 1))}>
        <INext />
      </button>
    </div>
  )
}

/** One bar per month; the selected month is highlighted and bars are clickable. */
export function MonthBars({ points, selected, onPick, color = "var(--accent)", label }: { points: Series; selected?: string; onPick?: (key: string) => void; color?: string; label: string }) {
  const [hover, setHover] = useState<number | null>(null)
  const max = Math.max(1, ...points.map((p) => p[1]))
  const shown = hover ?? points.findIndex((p) => p[0].slice(0, 7) === selected)
  return (
    <div className="mbars" role="img" aria-label={`${label}: ${points.map((p) => `${parseDate(p[0]).toLocaleDateString("en-US", { month: "short" })} ${dollars(p[1])}`).join(", ")}`}>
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
            <span className="tip num">{i === shown ? compact(p[1]) : ""}</span>
            <span className="col" style={{ height: `${Math.max(2, (p[1] / max) * 100)}%`, background: on || i === hover ? color : undefined }} />
            <span className="lbl">{parseDate(p[0]).toLocaleDateString("en-US", { month: "short" })[0]}</span>
          </button>
        )
      })}
    </div>
  )
}

export function Stat({ label, value, sub, tone }: { label: string; value: React.ReactNode; sub?: React.ReactNode; tone?: "good" | "bad" }) {
  return (
    <div className="kpi">
      <span className="label">{label}</span>
      <span className={`value num ${tone ?? ""}`}>{value}</span>
      {sub != null && <span className="sub">{sub}</span>}
    </div>
  )
}

export function PageHead({ title, sub, children, back }: { title: string; sub?: React.ReactNode; children?: React.ReactNode; back?: { href: string; label: string } }) {
  return (
    <header className="head">
      <div className="head-left">
        {back && (
          <a href={back.href} className="muted">
            ← {back.label}
          </a>
        )}
        <h1>{title}</h1>
        {sub && <span className="muted">{sub}</span>}
      </div>
      {children && <div className="head-right">{children}</div>}
    </header>
  )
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

export function Failed({ error }: { error: string }) {
  return <div className="card empty bad">Couldn't load this page: {error}</div>
}

export const PERIODS = ["1M", "3M", "YTD", "1Y", "ALL"]
