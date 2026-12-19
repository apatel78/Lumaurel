// The React sidebar on the server-rendered settings pages (templates/layout.html),
// so every page has the same sidebar. Loaded as /app/shell.js.
import { StrictMode, useEffect, useState } from "react"
import { createRoot } from "react-dom/client"
import { api, tabCache, type SidebarData } from "./api"
import { Sidebar } from "./components/Sidebar"
import { isDemo, setDemo } from "./format"
import css from "./sidebar.css?inline"

function Shell({ page }: { page: string }) {
  // Drawn at once from this tab's last copy, then refreshed.
  const [data, setData] = useState<SidebarData | null>(() => tabCache.get<SidebarData>("sidebar"))
  const [syncing, setSyncing] = useState(false)
  useEffect(() => {
    api.sidebar().then((d) => {
      setData(d)
      tabCache.set("sidebar", d)
    }, () => {})
  }, [])
  const sync = async () => {
    setSyncing(true)
    try {
      await api.sync()
    } finally {
      location.reload()
    }
  }
  return (
    <Sidebar
      page={page}
      accounts={data?.accounts ?? []}
      uncategorized={data?.uncategorized ?? 0}
      lastSync={data?.last_sync_label ?? "…"}
      syncing={syncing}
      onSync={sync}
      demo={isDemo()}
      onToggleDemo={() => {
        setDemo(!isDemo())
        location.reload()
      }}
    />
  )
}

const style = document.createElement("style")
style.textContent = css
document.head.append(style)
const root = document.getElementById("side-root")
if (root) {
  createRoot(root).render(
    <StrictMode>
      <Shell page={root.dataset.page ?? "settings"} />
    </StrictMode>,
  )
}
