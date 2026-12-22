import { useState, type CSSProperties, type ReactNode } from "react"

const COLLAPSED_KEY = "lumaurel-accounts-collapsed"
function loadCollapsed(): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(COLLAPSED_KEY) || "[]")
    return Array.isArray(v) ? v : []
  } catch {
    return []
  }
}
/** Which cards are folded away, remembered on this device. */
export function useCollapsed() {
  const [shut, setShut] = useState<string[]>(loadCollapsed)
  const toggle = (key: string) =>
    setShut(() => {
      // Read again: other cards on the page save here too.
      const s = loadCollapsed()
      const next = s.includes(key) ? s.filter((k) => k !== key) : [...s, key]
      localStorage.setItem(COLLAPSED_KEY, JSON.stringify(next))
      return next
    })
  return { isShut: (key: string) => shut.includes(key), toggle }
}

/** The bordered chevron that folds a card: down is open, right is shut. */
export function FoldChev({ title, shut, onToggle }: { title: string; shut: boolean; onToggle: () => void }) {
  return (
    <button type="button" className={`fold-chev${shut ? " shut" : ""}`} aria-label={`${shut ? "Expand" : "Collapse"} ${title}`} aria-expanded={!shut} onClick={onToggle}>
      <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <path d="M3 5.25 7 9l4-3.75" />
      </svg>
    </button>
  )
}

/** A card title that folds the card away: click it, or the chevron beside it. */
export function FoldHead({ title, sub, shut, onToggle, children }: { title: string; sub?: ReactNode; shut: boolean; onToggle: () => void; children?: ReactNode }) {
  return (
    <div className="card-head fold-head">
      <FoldChev title={title} shut={shut} onToggle={onToggle} />
      <button type="button" className="fold-title" aria-expanded={!shut} onClick={onToggle}>
        <h2>{title}</h2>
        {sub}
      </button>
      {children}
    </div>
  )
}

/** A card that always stays open: graphs, and the cards beside them. Same heading as a FoldCard, without the chevron. */
export function Card({ title, sub, head, style, className = "card", children }: { title: string; sub?: ReactNode; head?: ReactNode; style?: CSSProperties; className?: string; children?: ReactNode }) {
  return (
    <section className={className} style={style}>
      <div className="card-head">
        <div>
          <h2>{title}</h2>
          {sub}
        </div>
        {head}
      </div>
      {children}
    </section>
  )
}

/** A whole card that folds. `id` is what's remembered; `head` sits right of the title while it's open. */
export function FoldCard({ id, title, sub, head, style, className = "card", children }: { id: string; title: string; sub?: ReactNode; head?: ReactNode; style?: CSSProperties; className?: string; children?: ReactNode }) {
  const { isShut, toggle } = useCollapsed()
  const shut = isShut(id)
  const top = (
    <FoldHead title={title} sub={!shut && sub} shut={shut} onToggle={() => toggle(id)}>
      {!shut && head}
    </FoldHead>
  )
  return (
    <section className={`${className} fold-card${shut ? " folded" : ""}`} style={style}>
      {className === "tx-card" ? <div className="tx-head">{top}</div> : top}
      {!shut && children}
    </section>
  )
}
