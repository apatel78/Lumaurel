import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"

const GAP = 6
const EDGE = 8
const TALLEST = 380

/**
 * A menu under (or above, near the bottom of the screen) the button that opened it. It's drawn on top of everything, so no card,
 * list or panel cuts it off. A click or Tab elsewhere, or Escape, closes it; Escape goes no further, so a form or panel stays open.
 */
export function Popover({ anchor, onClose, width = 240, className = "", children }: { anchor: HTMLElement; onClose: (refocus: boolean) => void; width?: number; className?: string; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null)
  // Inside an open panel, or it couldn't be used: a modal panel shuts off everything around it.
  const [host] = useState(() => anchor.closest<HTMLElement>("dialog[open]") ?? document.body)
  const close = useRef(onClose)
  close.current = onClose

  useLayoutEffect(() => {
    const el = box.current!
    el.showPopover?.()
    const place = () => {
      const r = anchor.getBoundingClientRect()
      const [vw, vh] = [document.documentElement.clientWidth, document.documentElement.clientHeight]
      // What the on-screen keyboard leaves.
      const top = window.visualViewport?.offsetTop ?? 0
      const bottom = top + (window.visualViewport?.height ?? vh)
      const w = Math.min(Math.max(r.width, width), vw - 2 * EDGE)
      const [below, above] = [bottom - r.bottom - GAP - EDGE, r.top - top - GAP - EDGE]
      const up = below < Math.min(el.scrollHeight, 260) && above > below
      Object.assign(el.style, {
        width: `${w}px`,
        left: `${Math.max(EDGE, Math.min(r.left, vw - w - EDGE))}px`,
        top: up ? "auto" : `${r.bottom + GAP}px`,
        bottom: up ? `${vh - r.top + GAP}px` : "auto",
        maxHeight: `${Math.max(120, Math.min(TALLEST, up ? above : below))}px`,
      })
    }
    place()
    window.addEventListener("scroll", place, true)
    window.addEventListener("resize", place)
    window.visualViewport?.addEventListener("resize", place)
    return () => {
      window.removeEventListener("scroll", place, true)
      window.removeEventListener("resize", place)
      window.visualViewport?.removeEventListener("resize", place)
    }
  }, [anchor, width])

  useEffect(() => {
    const away = (e: Event) => {
      const to = e.target as Node
      if (!box.current?.contains(to) && !anchor.contains(to)) close.current(false)
    }
    document.addEventListener("pointerdown", away, true)
    document.addEventListener("focusin", away)
    return () => {
      document.removeEventListener("pointerdown", away, true)
      document.removeEventListener("focusin", away)
    }
  }, [anchor])

  return createPortal(
    <div
      ref={box}
      popover="manual"
      className={`pop ${className}`}
      onKeyDown={(e) => {
        // React hands these to the form around the button too; they're the menu's own.
        e.stopPropagation()
        if (e.key !== "Escape") return
        e.preventDefault()
        onClose(true)
      }}
      onSubmit={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
    >
      {children}
    </div>,
    host,
  )
}

/** "⋯": a row's buttons in one menu, where there's no room for them side by side. */
export function RowMenu({ label, items }: { label: string; items: { label: string; bad?: boolean; onPick: () => void }[] }) {
  const button = useRef<HTMLButtonElement>(null)
  const list = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  const close = (refocus: boolean) => {
    setOpen(false)
    if (refocus) button.current?.focus()
  }
  useEffect(() => {
    if (open) list.current?.querySelector("button")?.focus()
  }, [open])
  return (
    <>
      <button ref={button} type="button" className="icon-btn row-menu" aria-label={label} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
          <circle cx="5" cy="12" r="1.8" />
          <circle cx="12" cy="12" r="1.8" />
          <circle cx="19" cy="12" r="1.8" />
        </svg>
      </button>
      {open && (
        <Popover anchor={button.current!} onClose={close} width={180}>
          <div
            ref={list}
            role="menu"
            aria-label={label}
            className="pop-list"
            onKeyDown={(e) => {
              const step = { ArrowDown: 1, ArrowUp: -1 }[e.key]
              if (!step) return
              e.preventDefault()
              const all = [...list.current!.querySelectorAll("button")]
              all[(all.indexOf(document.activeElement as HTMLButtonElement) + step + all.length) % all.length].focus()
            }}
          >
            {items.map((i) => (
              <button
                key={i.label}
                type="button"
                role="menuitem"
                className={i.bad ? "pop-item bad" : "pop-item"}
                onClick={() => {
                  close(true)
                  i.onPick()
                }}
              >
                {i.label}
              </button>
            ))}
          </div>
        </Popover>
      )}
    </>
  )
}
