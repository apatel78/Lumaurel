// What Back does: closes whatever is open over the page first (a panel, a sheet, a question), and otherwise returns to
// where you were on the page before.
import { useEffect, useRef } from "react"

// ---- Closing what's open -------------------------------------------------------------

interface Layer {
  close: () => void
}
/** What's open over the page, the topmost last. */
const layers: Layer[] = []
/** How many of the browser's history entries were added for them. */
let depth = 0
/** Taking entries back out: the answer to that isn't you pressing Back. */
let leaving: string | null = null
let quiet = false
/** The address while something is open: what you pick in a sheet changes it. */
let here = ""

const depthNow = () => (history.state as { layer?: number } | null)?.layer ?? 0

/** Makes the history match what's open. One closing as another opens hands its entry on. */
function settle() {
  if (leaving != null || depth === layers.length) return
  if (depth < layers.length) {
    while (depth < layers.length) history.pushState({ ...history.state, layer: ++depth }, "")
    here = location.href
    return
  }
  const back = depthNow() - layers.length
  depth = layers.length
  // A link already took you somewhere else, which left them behind.
  if (back <= 0) return
  leaving = location.href
  history.go(-back)
}

function onPop() {
  if (leaving != null) {
    // Filters picked in a sheet are in the address: keep them.
    if (location.href !== leaving) {
      quiet = true
      history.replaceState(history.state, "", leaving)
    }
    leaving = null
    settle()
    return
  }
  depth = depthNow()
  const closing = layers.length > depth
  while (layers.length > depth) layers.pop()!.close()
  // The page under it keeps what you picked. Following a link gets here too, with nothing in its state yet.
  if (closing && history.state && location.href !== here) {
    quiet = true
    history.replaceState(history.state, "", here)
  }
}

if (typeof window !== "undefined") {
  window.addEventListener("popstate", onPop)
  window.addEventListener(
    "hashchange",
    (e) => {
      if (quiet) e.stopImmediatePropagation()
      quiet = false
    },
    true,
  )
}

/** Changes the address without going anywhere, for what you picked on the page. */
export function setAddress(url: string) {
  history.replaceState(history.state, "", url)
  here = location.href
}

/** Back closes this instead of leaving the page. Call what it returns once it has closed some other way. */
export function closeOnBack(close: () => void): () => void {
  const layer = { close }
  layers.push(layer)
  setTimeout(settle)
  return () => {
    const i = layers.indexOf(layer)
    if (i >= 0) layers.splice(i, 1)
    setTimeout(settle)
  }
}

export function useCloseOnBack(close: () => void, open = true) {
  const now = useRef(close)
  now.current = close
  useEffect(() => (open ? closeOnBack(() => now.current()) : undefined), [open])
}

// ---- Your place on each page ------------------------------------------------------------

const KEY = "lumaurel-places"
/** Long enough for a page to load what you had scrolled to. */
const WAIT_MS = 3000

/** Remembers how far down each visited page was. The returned `arrive` goes on every change of address. */
export function keepPlaces() {
  let places: Record<string, number> = {}
  try {
    places = JSON.parse(sessionStorage.getItem(KEY) ?? "{}")
  } catch {
    // Nothing remembered, then.
  }
  history.scrollRestoration = "manual"
  let at = ""
  let stop = () => {}
  const seek = (y: number) => {
    const until = Date.now() + WAIT_MS
    let frame = 0
    const step = () => {
      window.scrollTo(0, y)
      if (Math.abs(window.scrollY - y) > 1 && Date.now() < until) frame = requestAnimationFrame(step)
      else stop()
    }
    // Yours wins over ours.
    const own = ["wheel", "touchstart", "keydown", "mousedown"]
    const give = () => stop()
    own.forEach((e) => window.addEventListener(e, give, { passive: true }))
    stop = () => {
      cancelAnimationFrame(frame)
      own.forEach((e) => window.removeEventListener(e, give))
      stop = () => {}
    }
    step()
  }
  /** Whether this is a page you came Back to. */
  const arrive = (): boolean => {
    stop()
    const known = (history.state as { at?: string } | null)?.at
    at = known ?? Math.random().toString(36).slice(2, 10)
    if (!known) history.replaceState({ ...history.state, at }, "")
    if (known && places[at]) seek(places[at])
    else window.scrollTo(0, 0)
    return !!known
  }
  const note = () => {
    places[at] = Math.round(window.scrollY)
  }
  const save = () => {
    try {
      sessionStorage.setItem(KEY, JSON.stringify(Object.fromEntries(Object.entries(places).slice(-50))))
    } catch {
      // Private browsing with no room: places last as long as the page.
    }
  }
  arrive()
  window.addEventListener("scroll", note, { passive: true })
  window.addEventListener("pagehide", save)
  return {
    arrive,
    stop: () => {
      stop()
      window.removeEventListener("scroll", note)
      window.removeEventListener("pagehide", save)
    },
  }
}
