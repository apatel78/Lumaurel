// The React sidebar on the server-rendered settings pages (templates/layout.html),
// so every page has the same sidebar. Loaded as /app/shell.js.
import { StrictMode, useEffect, useState } from "react"
import { createRoot } from "react-dom/client"
import { api, tabCache, type SidebarData } from "./api"
import { Sidebar } from "./components/Sidebar"
import { SAMPLE_HELP, SAMPLE_TEXT, mayLeaveDemo, mayStartDemo } from "./demo"
import { isDemo, setDemo } from "./format"
import css from "./sidebar.css?inline"
import confirmCss from "./confirm.css?inline"
import { confirmDialog } from "./confirm"
import { busyHere, settleHere, toastMs, useSync } from "./syncStatus"

const FLASH = "lumaurel-sync-flash"

/** A toast like the server's own flash (templates/toast_flash.html), in the page's #toasts. */
function showToast(message: string, failed: boolean) {
  const box = document.getElementById("toasts")
  if (!box || !message) return
  const div = document.createElement("div")
  div.className = failed ? "toast error" : "toast"
  div.setAttribute("role", "status")
  const p = document.createElement("p")
  p.textContent = message
  const close = document.createElement("button")
  close.type = "button"
  close.className = "btn small ghost"
  close.dataset.toastClose = ""
  close.setAttribute("aria-label", "Dismiss")
  close.textContent = "✕"
  div.append(p, close)
  box.append(div)
  setTimeout(() => div.remove(), toastMs(message))
}

/** The answer to a sync pressed just before this page reloaded. */
function takeFlash(): { message: string; failed: boolean } | null {
  try {
    const v = sessionStorage.getItem(FLASH)
    sessionStorage.removeItem(FLASH)
    return v ? JSON.parse(v) : null
  } catch {
    return null
  }
}

/** Something typed, being saved, or a bank's sign-in window open: a reload would throw it away. */
function midway(): boolean {
  if (document.body.dataset.busy) return true
  if ([...document.querySelectorAll("iframe[id^='plaid-link']")].some((f) => f.getClientRects().length > 0)) return true
  return [...document.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>(".main input[type=text], .main textarea")].some((f) => f.value !== f.defaultValue)
}

const onConnections = () => location.pathname.startsWith("/settings/connections")

function Shell({ page }: { page: string }) {
  // Drawn at once from this tab's last copy, then refreshed.
  const [data, setData] = useState<SidebarData | null>(() => tabCache.get<SidebarData>("sidebar"))
  const load = () =>
    api.sidebar().then((d) => {
      setData(d)
      tabCache.set("sidebar", d)
    }, () => {})
  useEffect(() => {
    load()
    const f = takeFlash()
    if (f) showToast(f.message, f.failed)
  }, [])
  // The page itself comes from the server; the note about sample data goes on top of it.
  const sample = !!data?.sample && !isDemo()
  useEffect(() => {
    if (!sample) return
    const note = document.createElement("p")
    note.className = "demo-note"
    const link = document.createElement("a")
    link.href = SAMPLE_HELP
    link.textContent = "Start with your own"
    note.append(`${SAMPLE_TEXT} `, link)
    document.getElementById("main")?.prepend(note)
    return () => note.remove()
  }, [sample])
  // The page shows what the sync changed (Connections lists the runs), so it reloads, and says
  // what happened once it has. Not while you're in the middle of something, though: then only the
  // sidebar updates. A sync this tab just watched matters to Connections alone.
  const { syncing: syncingNow, sync } = useSync({
    running: data?.sync_running,
    onDone: (message, failed) => {
      if (message === undefined ? !onConnections() || midway() : midway()) {
        if (message) showToast(message, !!failed)
        return void load()
      }
      if (message === undefined) return location.reload()
      try {
        sessionStorage.setItem(FLASH, JSON.stringify({ message, failed: !!failed }))
      } catch {
        // Then just reload.
      }
      location.reload()
    },
  })
  // A connect or history download submitted on this page is a sync too, and pressing Sync now
  // on top of it would cut its page off (static/app.js marks the page busy).
  const [pageBusy, setPageBusy] = useState(false)
  useEffect(() => {
    const on = () => {
      setPageBusy(true)
      if (onConnections()) busyHere()
    }
    const off = () => {
      setPageBusy(false)
      settleHere()
    }
    document.addEventListener("lumaurel:busy", on)
    document.addEventListener("lumaurel:idle", off)
    // Coming back to this page with the browser's Back button shows it as it was left.
    const back = (e: PageTransitionEvent) => e.persisted && setPageBusy(false)
    window.addEventListener("pageshow", back)
    return () => {
      document.removeEventListener("lumaurel:busy", on)
      document.removeEventListener("lumaurel:idle", off)
      window.removeEventListener("pageshow", back)
    }
  }, [])
  const syncing = syncingNow || pageBusy
  return (
    <Sidebar
      // These pages aren't the app, so "#/accounts" alone would stay here.
      base="/app/"
      page={page}
      accounts={data?.accounts ?? []}
      uncategorized={data?.uncategorized ?? 0}
      lastSync={data?.last_sync_label ?? "…"}
      syncing={syncing}
      onSync={sync}
      demo={isDemo()}
      attention={data?.attention}
      onToggleDemo={async () => {
        const failed = (m: string) => showToast(m, true)
        if (!(await (isDemo() ? mayLeaveDemo(failed) : mayStartDemo(failed)))) return
        setDemo(!isDemo())
        tabCache.clear()
        location.reload()
      }}
    />
  )
}

const style = document.createElement("style")
style.textContent = css + confirmCss
// The server pages' data-confirm forms use the same popup (static/app.js).
;(window as unknown as { lumaurelConfirm: typeof confirmDialog }).lumaurelConfirm = confirmDialog
document.head.append(style)
const root = document.getElementById("side-root")
if (root) {
  createRoot(root).render(
    <StrictMode>
      <Shell page={root.dataset.page ?? "settings"} />
    </StrictMode>,
  )
}
