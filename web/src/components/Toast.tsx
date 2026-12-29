import { useEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import type { Msg } from "../api"
import { toastMs } from "../syncStatus"

export interface ToastMessage {
  text: string
  bad?: boolean
  undo?: Msg["undo"]
}

/** Long enough to notice a slip and reach for Undo. */
const UNDO_MS = 12_000
/** Sent by a panel as it opens and closes. */
export const PANEL_CHANGE = "lumaurel:panel"
const mac = typeof navigator !== "undefined" && /Mac/.test(navigator.platform)
const coarse = typeof window !== "undefined" && !!window.matchMedia?.("(pointer: coarse)").matches
const host = () => document.querySelector<HTMLElement>("dialog.panel[open]") ?? document.body

/** What just happened, for a few seconds, with Undo where there is one. */
export function Toast({ toast, onDone, onUndo }: { toast: ToastMessage; onDone: () => void; onUndo: (undo: NonNullable<Msg["undo"]>) => void }) {
  const box = useRef<HTMLDivElement>(null)
  // Inside an open panel, or its buttons couldn't be pressed: a modal panel shuts off everything around it.
  const [home, setHome] = useState(host)
  useEffect(() => {
    const move = () => setHome(host())
    move()
    window.addEventListener(PANEL_CHANGE, move)
    return () => window.removeEventListener(PANEL_CHANGE, move)
  }, [])
  // A popover, so it shows above everything.
  // Not while its panel is being closed and taken away: it moves to the page right after, and shows there.
  useEffect(() => {
    if (box.current?.isConnected) box.current.showPopover?.()
  }, [toast, home])

  const [held, setHeld] = useState(false)
  useEffect(() => {
    if (held) return
    const t = setTimeout(onDone, toast.undo ? UNDO_MS : toastMs(toast.text))
    return () => clearTimeout(t)
  }, [toast, held, onDone])

  const from = useRef<HTMLElement | null>(null)
  const { undo } = toast
  useEffect(() => {
    if (!undo) return
    const key = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.shiftKey || e.key.toLowerCase() !== "z") return
      // In a text box it undoes the typing.
      if ((e.target as HTMLElement).matches?.("textarea, input:not([type=checkbox], [type=radio])")) return
      e.preventDefault()
      onUndo(undo)
    }
    window.addEventListener("keydown", key)
    return () => window.removeEventListener("keydown", key)
  }, [undo, onUndo])

  return createPortal(
    <div
      className={toast.bad ? "app-toast bad-toast" : "app-toast"}
      // The app's own status line (App.tsx) reads it out, except inside a panel, which shuts that off.
      role={home === document.body ? undefined : "status"}
      popover="manual"
      ref={box}
      onMouseEnter={() => setHeld(true)}
      onMouseLeave={() => setHeld(false)}
      onFocus={(e) => {
        from.current = e.relatedTarget as HTMLElement | null
        setHeld(true)
      }}
      onBlur={() => setHeld(false)}
    >
      <span>{toast.text}</span>
      {undo && (
        <button
          type="button"
          className="toast-undo"
          aria-keyshortcuts="Meta+Z Control+Z"
          onClick={() => {
            onUndo(undo)
            // The button goes away; put the keyboard back where it was.
            const back = from.current?.isConnected ? from.current : document.getElementById("content")
            back?.focus({ preventScroll: true })
          }}
        >
          Undo
          {!coarse && <kbd aria-hidden="true">{mac ? "⌘Z" : "Ctrl Z"}</kbd>}
        </button>
      )}
    </div>,
    home,
  )
}
