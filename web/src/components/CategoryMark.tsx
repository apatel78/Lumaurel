import { useEffect, useRef, useState } from "react"
import type { Category } from "../api"
import { categoryColor } from "../format"

/** A category's emoji if it has one, otherwise its color dot. */
export function CategoryMark({ c, fallback }: { c: Pick<Category, "key" | "color" | "icon"> | undefined; fallback?: string }) {
  if (c?.icon) return <span className="cat-icon" aria-hidden="true">{c.icon}</span>
  return <span className="dot" style={{ background: c ? categoryColor(c) : (fallback ?? categoryColor(undefined)) }} />
}

/** "🐶 Pets", or just "Pets" without an icon (for <option>s and titles). */
export const categoryLabel = (c: Pick<Category, "name" | "icon">) => (c.icon ? `${c.icon} ${c.name}` : c.name)

const SUGGESTED = [
  "🏠", "💡", "🛒", "🍽️", "☕", "⛽", "🚗", "🚌", "✈️", "🏨", "🛍️", "📦", "📺", "🎵", "🎮", "🎬",
  "🏥", "💊", "🦷", "💪", "💇", "🎓", "📚", "🎁", "❤️", "🐶", "🐱", "👶", "🧾", "🏦", "💳", "💸",
  "💰", "📈", "🪙", "🔁", "📱", "💻", "🔧", "🌱", "🍺", "🍕", "🎉", "⚽", "🧳", "🏖️", "🚲", "🧺",
]

const COLORS = [
  "#338ced", "#16b8d6", "#00a888", "#0aac23", "#84cc16", "#d28e05", "#e76624", "#eb6263",
  "#e24d8b", "#c07be8", "#9887ef", "#6366f1", "#78716c", "#8b8f97", "#64748b", "#6b6f78",
]

const COLOR_NAMES = ["Blue", "Cyan", "Teal", "Green", "Lime", "Amber", "Orange", "Red", "Pink", "Purple", "Lavender", "Indigo", "Stone", "Gray", "Slate", "Charcoal"]

type Look = { color: string; icon: string }

/**
 * How a category looks: a color dot or an emoji. One button shows the current look; its panel
 * has a Color tab and an Emoji tab. Picking a color uses the dot; picking an emoji uses the emoji
 * (the color is still kept for bars and charts).
 */
export function AppearancePicker({ value, onChange }: { value: Look; onChange: (v: Look) => void }) {
  const [open, setOpen] = useState(false)
  const [tab, setTab] = useState<"color" | "emoji">(value.icon ? "emoji" : "color")
  const box = useRef<HTMLDivElement>(null)
  // A click elsewhere or Esc closes it.
  useEffect(() => {
    if (!open) return
    const away = (e: MouseEvent) => box.current && !box.current.contains(e.target as Node) && setOpen(false)
    const esc = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return
      setOpen(false)
      box.current?.querySelector<HTMLElement>(".look-btn")?.focus()
    }
    document.addEventListener("mousedown", away)
    document.addEventListener("keydown", esc)
    return () => {
      document.removeEventListener("mousedown", away)
      document.removeEventListener("keydown", esc)
    }
  }, [open])
  const pickColor = (color: string) => onChange({ color, icon: "" })
  const pickIcon = (icon: string) => onChange({ ...value, icon })
  const custom = !COLORS.includes(value.color.toLowerCase())
  return (
    <div className="look-picker" ref={box}>
      <button
        type="button"
        className="look-btn"
        aria-label={value.icon ? `Look: ${value.icon}. Change` : "Look: color dot. Change"}
        aria-expanded={open}
        title="Color or emoji"
        onClick={() => {
          if (!open) setTab(value.icon ? "emoji" : "color")
          setOpen((o) => !o)
        }}
      >
        {value.icon ? <span className="look-emoji">{value.icon}</span> : <span className="look-dot" style={{ background: value.color }} />}
      </button>
      {open && (
        <div className="look-pop" role="dialog" aria-label="Color or emoji">
          <div className="seg look-tabs" role="tablist">
            <button type="button" role="tab" aria-selected={tab === "color"} aria-pressed={tab === "color"} onClick={() => setTab("color")}>
              Color
            </button>
            <button type="button" role="tab" aria-selected={tab === "emoji"} aria-pressed={tab === "emoji"} onClick={() => setTab("emoji")}>
              Emoji
            </button>
          </div>
          {tab === "color" ? (
            <div className="look-grid colors">
              {COLORS.map((c, i) => (
                <button
                  type="button"
                  key={c}
                  aria-label={COLOR_NAMES[i]}
                  title={COLOR_NAMES[i]}
                  aria-pressed={!value.icon && value.color.toLowerCase() === c}
                  onClick={() => {
                    pickColor(c)
                    setOpen(false)
                  }}
                >
                  <span style={{ background: c }} />
                </button>
              ))}
              <label className={`look-custom${!value.icon && custom ? " on" : ""}`} title="Any color">
                <input type="color" aria-label="Any color" value={value.color} onChange={(e) => pickColor(e.target.value)} />
                <span>Custom…</span>
              </label>
            </div>
          ) : (
            <>
              <div className="look-grid emojis">
                {SUGGESTED.map((e) => (
                  <button
                    type="button"
                    key={e}
                    aria-pressed={e === value.icon}
                    onClick={() => {
                      pickIcon(e)
                      setOpen(false)
                    }}
                  >
                    {e}
                  </button>
                ))}
              </div>
              <input
                className="input"
                maxLength={12}
                placeholder="Or type or paste any emoji"
                aria-label="Any emoji"
                value={value.icon}
                onChange={(e) => pickIcon(e.target.value.trim())}
              />
            </>
          )}
        </div>
      )}
    </div>
  )
}
