import { within } from "../format"
import { api, type Account } from "../api"
import { useEffect, useRef, useState } from "react"
import { useCloseOnBack } from "../back"
import { getTheme, setTheme, type Theme } from "../theme"
import { IBank, IEye, IIncome, IList, IOverview, IPie, IPlane, IRepeat, ISettings, ISync, ITrend, IMoon, ISun, Logo } from "./Icons"

/** The four that stay on a phone's bottom bar; the rest are under More. */
const PHONE = ["", "transactions", "spending", "accounts"]

const NAV: { href: string; page: string; also?: string[]; label: string; icon: (p: { size?: number }) => React.ReactElement; badge?: boolean }[] = [
  { href: "#/", page: "", label: "Overview", icon: IOverview },
  { href: "#/transactions", page: "transactions", label: "Transactions", icon: IList, badge: true },
  { href: "#/trips", page: "trips", label: "Trips", icon: IPlane },
  { href: "#/spending", page: "spending", label: "Spending", icon: IPie },
  { href: "#/income", page: "income", label: "Income", icon: IIncome },
  { href: "#/recurring", page: "recurring", label: "Recurring", icon: IRepeat },
  { href: "#/investments", page: "investments", also: ["hsa", "loans"], label: "Investments", icon: ITrend },
  { href: "#/accounts", page: "accounts", label: "Accounts", icon: IBank },
  { href: "#/settings", page: "settings", also: ["rules"], label: "Settings", icon: ISettings },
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
  /** Banks that need you. */
  attention?: string[]
  /** Prefix for the links: "" inside the app, "/app/" on the server-rendered settings pages. */
  base?: string
}

export function Sidebar({ page, accounts, uncategorized, lastSync, syncing, onSync, demo, onToggleDemo, attention = [], base = "" }: Props) {
  const [theme, setThemeState] = useState<Theme>(getTheme)
  const nextTheme: Theme = theme === "light" ? "dark" : "light"
  // Which accounts have had nothing new is on Accounts; here only what you have to do something about.
  const trouble = attention.length > 0
  const institutions = new Set(accounts.map((a) => a.institution ?? a.name)).size
  const [more, setMore] = useState(false)
  const menu = useRef<HTMLDivElement>(null)
  const moreButton = useRef<HTMLButtonElement>(null)
  useEffect(() => setMore(false), [page])
  useCloseOnBack(() => setMore(false), more)
  useEffect(() => {
    if (!more) return
    const box = menu.current!
    // Top to bottom as it's drawn: the other pages, demo mode and sync, then the bar itself.
    const inOrder = () => {
      const all = [...box.querySelectorAll<HTMLElement>("a, button:not(:disabled), input")]
      const rank = (e: HTMLElement) => (e.classList.contains("extra") ? 0 : e.closest(".sync") ? 1 : 2)
      return all.sort((a, b) => rank(a) - rank(b))
    }
    inOrder()[0]?.focus()
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setMore(false)
        moreButton.current?.focus()
      }
      if (e.key !== "Tab") return
      const list = inOrder()
      const i = list.indexOf(document.activeElement as HTMLElement)
      e.preventDefault()
      list[(i + (e.shiftKey ? (i < 0 ? 0 : -1) : 1) + list.length) % list.length].focus()
    }
    window.addEventListener("keydown", key)
    return () => window.removeEventListener("keydown", key)
  }, [more])
  // Handed to someone in demo mode, nothing here can be synced.
  const [locked, setLocked] = useState(false)
  useEffect(() => {
    if (!demo) return setLocked(false)
    let live = true
    api.demoLock().then((l) => live && setLocked(l.locked), () => {})
    return () => {
      live = false
    }
  }, [demo])
  const synced = (a: { is_manual?: boolean; connected?: boolean }) => !a.is_manual && a.connected !== false
  const inMore = NAV.some((n) => !PHONE.includes(n.page) && (n.page === page || n.also?.includes(page)))
  return (
    <aside className={more ? "side more" : "side"}>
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
      {more && <div className="more-scrim" onClick={() => setMore(false)} />}
      <div className="side-menu" ref={menu}>
      <nav className="nav" aria-label="Main">
        {NAV.map(({ href, page: p, also, label, icon: Icon, badge }) => (
          <a key={href} href={base + href} className={PHONE.includes(p) ? "nv" : "nv extra"} onClick={() => setMore(false)} aria-current={p === page || also?.includes(page) ? "page" : undefined}>
            <Icon />
            <span className="grow">{label}</span>
            {badge && uncategorized > 0 && <span className="badge">{uncategorized.toLocaleString()}</span>}
          </a>
        ))}
        <button ref={moreButton} type="button" className={inMore ? "nv more-btn here" : "nv more-btn"} aria-expanded={more} onClick={() => setMore((m) => !m)}>
          <span className="dots" aria-hidden="true">⋯</span>
          <span className="grow">More</span>
          {trouble && <span className="dot warn-dot" />}
        </button>
      </nav>

      <div className="sync">
        <button
          type="button"
          className="theme-row"
          onClick={() => {
            setTheme(nextTheme)
            setThemeState(nextTheme)
          }}
        >
          {theme === "light" ? <IMoon /> : <ISun />}
          {nextTheme === "dark" ? "Dark mode" : "Light mode"}
        </button>
        <label className="demo-toggle" title="Show made-up amounts so you can show the app to someone (⌘⇧H)">
          <IEye />
          <span className="grow">Demo mode</span>
          <span className="switch">
            <input type="checkbox" role="switch" aria-label="Demo mode: made-up amounts" checked={demo} onChange={onToggleDemo} />
            <span />
          </span>
        </label>
        {/* Nothing to sync or count until there's an account. */}
        {accounts.some((a) => !a.is_manual) && !accounts.some(synced) && attention.length === 0 && (
          <div className="attention">
            <a href="/settings/connections" onClick={() => setMore(false)}>
              No bank is connected
            </a>
          </div>
        )}
        {(accounts.some(synced) || attention.length > 0) && (
          <>
        {attention.length > 0 && (
          <div className="attention">
            {(attention.length > 3 ? [...attention.slice(0, 2), `And ${attention.length - 2} more`] : attention).map((t) => (
              <a key={t} href="/settings/connections" onClick={() => setMore(false)}>
                {t}
              </a>
            ))}
          </div>
        )}
        {/* Only when it's true of everything: what's behind says so itself, above. */}
        {!trouble && (
          <div className="sync-status">
            <span className="dot" style={{ background: "#16a34a" }} />
            Synced {within(lastSync)}
          </div>
        )}
        <div className="muted" style={{ fontSize: 12 }}>
          {institutions} institution{institutions === 1 ? "" : "s"} · {accounts.length} account{accounts.length === 1 ? "" : "s"}
        </div>
        <button className="btn-outline" onClick={onSync} disabled={syncing || locked} title={locked ? "Locked in demo mode" : undefined} aria-busy={syncing || undefined}>
          <ISync />
          {syncing ? "Syncing…" : "Sync now"}
        </button>
          </>
        )}
      </div>
      </div>
    </aside>
  )
}
