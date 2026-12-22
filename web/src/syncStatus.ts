// "Sync now" for the React app and the server pages' sidebar (shell.tsx), with one idea of
// whether a sync is going that holds across this browser's tabs and reloads:
// - the tab that presses the button knows until its request answers;
// - other tabs hear of it through localStorage, and so does this tab after a reload;
// - a sync started anywhere else (another device, the daily job, a history download) shows up
//   as `sync_running` in the overview and sidebar data.
// While a sync this tab didn't start is going, the server is asked every few seconds until it's over.
import { useCallback, useEffect, useRef, useState } from "react"
import { api } from "./api"

export const SYNC_KEY = "lumaurel-sync"
/** Without word from the server, a sync started in this browser counts as going for this long at most. */
export const SYNC_MAX_MS = 3 * 60_000
/** A "nothing running" answer this soon after a start may come before the run opened, so it's not trusted yet. */
export const GRACE_MS = 4000
export const POLL_MS = 3000

export type Marker = { started: number } | { done: number; message?: string; failed?: boolean }

export function parseMarker(text: string | null): Marker | null {
  if (!text) return null
  try {
    const m = JSON.parse(text)
    if (typeof m?.started === "number" || typeof m?.done === "number") return m as Marker
  } catch {
    // Not ours.
  }
  return null
}

function readMarker(): Marker | null {
  try {
    return parseMarker(localStorage.getItem(SYNC_KEY))
  } catch {
    return null
  }
}

function writeMarker(m: Marker) {
  try {
    localStorage.setItem(SYNC_KEY, JSON.stringify(m))
  } catch {
    // Unavailable: only this tab knows, which is how it was before.
  }
}

/** When a sync this browser started (in another tab, or here before a reload) began, if it may still be going. */
export function startedAt(m: Marker | null, now: number): number | null {
  if (!m || !("started" in m)) return null
  return now - m.started < SYNC_MAX_MS ? m.started : null
}

/**
 * Whether a sync seen going since `since` is over, given what the server said (`running`
 * is undefined when the server doesn't say, or couldn't be asked).
 */
export function syncOver(since: number, now: number, running: boolean | undefined): boolean {
  if (running === true) return false
  if (running === false) return now - since >= GRACE_MS
  return now - since >= SYNC_MAX_MS
}

/** Long messages (two sources, a wait time) stay up long enough to read. */
export function toastMs(message: string): number {
  return Math.min(10_000, Math.max(4000, 1500 + message.length * 45))
}

interface Options {
  /** The server's `sync_running` from the latest overview or sidebar data. */
  running?: boolean
  /**
   * A sync ended. `message` is the server's answer when this tab (or another tab of this browser)
   * pressed the button; undefined when the sync was watched from outside.
   */
  onDone: (message?: string, failed?: boolean) => void
}

const BUSY_HERE = "lumaurel-busy-here"

/** Connecting or downloading history from the Connections page is a sync too: tell the other tabs. */
export function busyHere() {
  try {
    sessionStorage.setItem(BUSY_HERE, "1")
  } catch {
    return
  }
  writeMarker({ started: Date.now() })
}

/** It has its answer, or this tab moved on (a sync that carries on shows up as `sync_running`). */
export function settleHere() {
  try {
    if (!sessionStorage.getItem(BUSY_HERE)) return
    sessionStorage.removeItem(BUSY_HERE)
  } catch {
    return
  }
  writeMarker({ done: Date.now() })
}

export function useSync({ running, onDone }: Options) {
  const [mine, setMine] = useState(false)
  // Since when a sync this tab didn't start has been going.
  const [watching, setWatching] = useState<number | null>(() => {
    settleHere()
    return startedAt(readMarker(), Date.now())
  })
  const done = useRef(onDone)
  done.current = onDone

  // The page was opened, or refreshed, while the server was busy.
  useEffect(() => {
    if (running && !mine) setWatching((w) => w ?? Date.now())
  }, [running, mine])

  // Another tab pressed the button, or got its answer.
  useEffect(() => {
    const on = (e: StorageEvent) => {
      if (e.key !== SYNC_KEY) return
      const m = parseMarker(e.newValue)
      if (!m) return
      if ("started" in m) setWatching(m.started)
      else {
        setWatching(null)
        done.current(m.message, m.failed)
      }
    }
    window.addEventListener("storage", on)
    return () => window.removeEventListener("storage", on)
  }, [])

  // Ask the server until it's over.
  useEffect(() => {
    if (watching == null || mine) return
    let live = true
    const t = setInterval(async () => {
      const d = await api.sidebar().catch(() => null)
      if (!live || !syncOver(watching, Date.now(), d?.sync_running)) return
      live = false
      setWatching(null)
      // Nobody will report on a sync whose tab went away; say it's over so a reload doesn't wait for it again.
      if (startedAt(readMarker(), Date.now()) != null) writeMarker({ done: Date.now() })
      done.current()
    }, POLL_MS)
    return () => {
      live = false
      clearInterval(t)
    }
  }, [watching, mine])

  const sync = useCallback(async () => {
    setMine(true)
    writeMarker({ started: Date.now() })
    let message: string
    let failed = false
    try {
      const r = await api.sync()
      message = r.message
      failed = r.status === "error"
    } catch (e) {
      message = (e as Error).message
      failed = true
    }
    writeMarker({ done: Date.now(), message, failed })
    setMine(false)
    setWatching(null)
    done.current(message, failed)
  }, [])

  return { syncing: mine || watching != null, sync }
}
