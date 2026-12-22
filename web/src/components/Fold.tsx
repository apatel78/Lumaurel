import { useState, type ReactNode } from "react"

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
    setShut((s) => {
      const next = s.includes(key) ? s.filter((k) => k !== key) : [...s, key]
      localStorage.setItem(COLLAPSED_KEY, JSON.stringify(next))
      return next
    })
  return { isShut: (key: string) => shut.includes(key), toggle }
}

/** A card title that folds the card away: click it, or the chevron on the right. */
export function FoldHead({ title, shut, onToggle, children }: { title: string; shut: boolean; onToggle: () => void; children?: ReactNode }) {
  return (
    <div className="card-head fold-head">
      <button type="button" className={`fold-chev${shut ? " shut" : ""}`} aria-label={`${shut ? "Expand" : "Collapse"} ${title}`} aria-expanded={!shut} onClick={onToggle}>
        <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M3 5.25 7 9l4-3.75" />
        </svg>
      </button>
      <button type="button" className="fold-title" aria-expanded={!shut} onClick={onToggle}>
        <h2>{title}</h2>
      </button>
      {children}
    </div>
  )
}
