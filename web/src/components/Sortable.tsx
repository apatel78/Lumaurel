import { useRef, useState, type ReactNode } from "react"
import { flushSync } from "react-dom"

export type Handle = React.ButtonHTMLAttributes<HTMLButtonElement>

/** The three bars you drag a row by (or focus and press the arrow keys). */
export function Grip(props: Handle) {
  return (
    <button type="button" className="grip" title="Drag to reorder, or use the arrow keys" {...props}>
      <svg width={14} height={14} viewBox="0 0 24 24" stroke="currentColor" strokeWidth={2} strokeLinecap="round" aria-hidden="true">
        <path d="M4 6h16M4 12h16M4 18h16" />
      </svg>
    </button>
  )
}

/** How long a dropped row takes to settle into its place (matches .sorting in the CSS). */
const SETTLE_MS = 180

/** Lets a row follow the pointer while the others slide out of its way. Only transforms change
 *  until it's dropped; then `done` gets the new position (or the old one, if cancelled). */
function dragRow(list: HTMLElement, from: number, down: React.PointerEvent, done: (to: number) => void) {
  const rows = [...list.children] as HTMLElement[]
  const li = rows[from]
  const boxes = rows.map((r) => ({ top: r.offsetTop, height: r.offsetHeight }))
  const box = boxes[from]
  const startY = down.pageY
  let pointerY = down.clientY
  let to = from
  let frame = 0
  list.classList.add("sorting")
  li.classList.add("dragging")

  const update = () => {
    const last = boxes[boxes.length - 1]
    const dy = Math.max(boxes[0].top - box.top, Math.min(last.top + last.height - box.top - box.height, pointerY + window.scrollY - startY))
    li.style.transform = `translateY(${dy}px)`
    // It takes another row's place once its leading edge passes that row's middle.
    const top = box.top + dy
    to = from
    boxes.forEach((b, i) => {
      const middle = b.top + b.height / 2
      if (i > from && top + box.height > middle) to = Math.max(to, i)
      if (i < from && top < middle) to = Math.min(to, i)
    })
    rows.forEach((r, i) => {
      if (i === from) return
      const shift = i > from && i <= to ? -box.height : i < from && i >= to ? box.height : 0
      r.style.transform = shift ? `translateY(${shift}px)` : ""
    })
  }
  // Near the top or bottom of the window, scroll along.
  const scroll = () => {
    const by = pointerY < 70 ? -10 : pointerY > window.innerHeight - 70 ? 10 : 0
    if (by) {
      window.scrollBy(0, by)
      update()
    }
    frame = requestAnimationFrame(scroll)
  }
  const move = (e: PointerEvent) => {
    pointerY = e.clientY
    update()
  }
  const drop = (e: PointerEvent) => {
    window.removeEventListener("pointermove", move)
    window.removeEventListener("pointerup", drop)
    window.removeEventListener("pointercancel", drop)
    cancelAnimationFrame(frame)
    // Letting go over the row mustn't count as a click that opens it.
    const swallow = (c: Event) => c.stopPropagation()
    window.addEventListener("click", swallow, true)
    setTimeout(() => window.removeEventListener("click", swallow, true))
    if (e.type === "pointercancel") {
      to = from
      rows.forEach((r) => r !== li && (r.style.transform = ""))
    }
    const target = boxes[to]
    const rest = to > from ? target.top + target.height - box.height : target.top
    li.classList.add("settling")
    li.style.transform = `translateY(${rest - box.top}px)`
    setTimeout(() => {
      list.classList.remove("sorting")
      li.classList.remove("dragging", "settling")
      done(to)
      rows.forEach((r) => (r.style.transform = ""))
    }, SETTLE_MS)
  }
  window.addEventListener("pointermove", move)
  window.addEventListener("pointerup", drop)
  window.addEventListener("pointercancel", drop)
  frame = requestAnimationFrame(scroll)
}

/** A list whose rows can be put in another order by dragging their handle (mouse or touch) or with the arrow keys on it. */
export function SortableList<T extends { id: string | number }>({ items, label, onOrder, children }: { items: T[]; label: (item: T) => string; onOrder: (next: T[]) => void; children: (item: T, grip: Handle, index: number) => ReactNode }) {
  const list = useRef<HTMLUListElement>(null)
  const busy = useRef(false)
  // The rows as last drawn: a drag ends well after the render it started in.
  const now = useRef(items)
  now.current = items

  const [said, setSaid] = useState("")
  const place = (id: T["id"], to: number) => {
    const from = now.current.findIndex((x) => x.id === id)
    if (from < 0 || from === to || to < 0 || to >= now.current.length) return
    const next = [...now.current]
    next.splice(to, 0, ...next.splice(from, 1))
    // Draw the new order before the drag's transforms come off, so nothing flickers.
    flushSync(() => onOrder(next))
    setSaid(`${label(next[to])}, ${to + 1} of ${next.length}`)
  }
  const grip = (item: T, i: number): Handle => ({
    "aria-label": `Move ${label(item)}`,
    onPointerDown: (down) => {
      if (down.button !== 0 || busy.current || !list.current) return
      down.preventDefault()
      busy.current = true
      dragRow(list.current, i, down, (to) => {
        busy.current = false
        place(item.id, to)
      })
    },
    onKeyDown: (e) => {
      if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return
      e.preventDefault()
      place(item.id, i + (e.key === "ArrowUp" ? -1 : 1))
      // Moving a row can drop focus; keep it on the handle.
      ;(e.target as HTMLElement).focus()
    },
  })
  return (
    <>
      <ul className="rec-list" ref={list}>
        {items.map((item, i) => children(item, grip(item, i), i))}
      </ul>
      <span className="sr-only" role="status">{said}</span>
    </>
  )
}
