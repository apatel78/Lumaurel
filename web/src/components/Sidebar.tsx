import type { Account } from "../api"
import { IBank, IEye, IIncome, IList, IOverview, IPie, IPlane, ISettings, ISync, ITrend, Logo } from "./Icons"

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
}

export function Sidebar({ page, accounts, uncategorized, lastSync, syncing, onSync, demo, onToggleDemo }: Props) {
  const stale = accounts.filter((a) => a.stale).length
  const institutions = new Set(accounts.map((a) => a.institution ?? a.name)).size
  return (
    <aside className="side">
      <div className="brand">
        <Logo />
        Lumaurel
      </div>
      <nav className="nav" aria-label="Main">
        {NAV.map(({ href, page: p, also, label, icon: Icon, badge }) => (
          <a key={href} href={href} className="nv" aria-current={p === page || also?.includes(page) ? "page" : undefined}>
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
