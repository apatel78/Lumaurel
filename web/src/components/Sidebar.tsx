import type { Account } from "../api"
import { useState } from "react"
import { getTheme, setTheme, type Theme } from "../theme"
import { IBank, IEye, IIncome, IList, IOverview, IPie, IPlane, ISettings, ISync, ITrend, IMoon, ISun, Logo } from "./Icons"

const NAV: { href: string; page: string; also?: string[]; label: string; icon: (p: { size?: number }) => React.ReactElement; badge?: boolean }[] = [
  { href: "#/", page: "", label: "Overview", icon: IOverview },
  { href: "#/transactions", page: "transactions", label: "Transactions", icon: IList, badge: true },
  { href: "#/trips", page: "trips", label: "Trips", icon: IPlane },
  { href: "#/spending", page: "spending", label: "Spending", icon: IPie },
  { href: "#/income", page: "income", label: "Income", icon: IIncome },
  { href: "#/investments", page: "investments", also: ["hsa", "loans"], label: "Investments", icon: ITrend },
  { href: "#/accounts", page: "accounts", label: "Accounts", icon: IBank },
  { href: "#/settings", page: "settings", also: ["rules", "recurring"], label: "Settings", icon: ISettings },
]

interface Props {
  page: string
  accounts: Account[]
  uncategorized: number
  lastSync: string
  syncing: boolean
  onSync: () => void
  demo: boolean
  onToggleDemo: () => void
  /** Prefix for the links: "" inside the app, "/app/" on the server-rendered settings pages. */
  base?: string
}

export function Sidebar({ page, accounts, uncategorized, lastSync, syncing, onSync, demo, onToggleDemo, base = "" }: Props) {
  const [theme, setThemeState] = useState<Theme>(getTheme)
  const nextTheme: Theme = theme === "light" ? "dark" : "light"
  const stale = accounts.filter((a) => a.stale).length
  const institutions = new Set(accounts.map((a) => a.institution ?? a.name)).size
  return (
    <aside className="side">
      <div className="brand">
        <Logo />
        <span className="grow">Lumaurel</span>
        <button
          type="button"
          className="theme-btn"
          aria-label={`Switch to ${nextTheme} mode`}
          title={`Switch to ${nextTheme} mode`}
          onClick={() => {
            setTheme(nextTheme)
            setThemeState(nextTheme)
          }}
        >
          {theme === "light" ? <IMoon /> : <ISun />}
        </button>
      </div>
      <nav className="nav" aria-label="Main">
        {NAV.map(({ href, page: p, also, label, icon: Icon, badge }) => (
          <a key={href} href={base + href} className="nv" aria-current={p === page || also?.includes(page) ? "page" : undefined}>
            <Icon />
            <span className="grow">{label}</span>
            {badge && uncategorized > 0 && <span className="badge">{uncategorized}</span>}
          </a>
        ))}
      </nav>

      <div className="sync">
        <label className="demo-toggle" title="Hide every amount so you can show the app to someone (⌘⇧H)">
          <IEye />
          <span className="grow">Demo mode</span>
          <span className="switch">
            <input type="checkbox" role="switch" aria-label="Demo mode: hide amounts" checked={demo} onChange={onToggleDemo} />
            <span />
          </span>
        </label>
        <div className="sync-status">
          <span className="dot" style={{ background: stale ? "#d28e05" : "#16a34a" }} />
          Synced {lastSync}
        </div>
        <div className="muted" style={{ fontSize: 12 }}>
          {institutions} institutions · {accounts.length} accounts · {stale ? `${stale} need attention` : "all current"}
        </div>
        <button className="btn-outline" onClick={onSync} disabled={syncing}>
          <ISync />
          {syncing ? "Syncing…" : "Sync now"}
        </button>
      </div>
    </aside>
  )
}
