import { useCallback, useEffect, useRef, useState } from "react"
import { api, tabCache, type Overview } from "./api"
import { InvestmentsCard, Kpis, MonthCard, NetWorthCard, UpcomingCard } from "./components/Cards"
import { INext, IPrev, ISearch } from "./components/Icons"
import { Sidebar } from "./components/Sidebar"
import { Transactions } from "./components/Transactions"
import { addMonths, isDemo, monthKey, setDemo } from "./format"
import { RecurringPage } from "./pages/Recurring"
import { RulesPage } from "./pages/Rules"
import { TripPage, TripsPage } from "./pages/Trips"
import type { PageProps } from "./pages/types"
import { AccountPage, AccountsPage } from "./pages/Accounts"
import { IncomePage } from "./pages/Income"
import { HsaPage, InvestmentsPage, LoansPage } from "./pages/Investments"
import { CategoriesPage, SettingsPage } from "./pages/Settings"
import { SpendingCategory, SpendingPage } from "./pages/Spending"

/** #/trips/3?x=1 → ["trips", "3"] */
const routeOf = () => location.hash.replace(/^#\/?/, "").split("?")[0].split("/").filter(Boolean)

function useRoute() {
  const [route, setRoute] = useState(routeOf)
  useEffect(() => {
    const on = () => {
      setRoute(routeOf())
      window.scrollTo(0, 0)
    }
    window.addEventListener("hashchange", on)
    return () => window.removeEventListener("hashchange", on)
  }, [])
  return route
}

export default function App() {
  const route = useRoute()
  const [month, setMonth] = useState<string | undefined>(() => new URLSearchParams(location.search).get("month") ?? undefined)
  // The current month's overview from earlier in this tab, so pages draw at once and refresh after.
  const [data, setData] = useState<Overview | null>(() => (month ? null : tabCache.get<Overview>("overview")))
  const [error, setError] = useState<string | null>(null)
  const [version, setVersion] = useState(0)
  const [query, setQuery] = useState("")
  const [debounced, setDebounced] = useState("")
  const [syncing, setSyncing] = useState(false)
  const [toast, setToast] = useState<string | null>(null)
  const [demo, setDemoState] = useState(isDemo)
  const search = useRef<HTMLInputElement>(null)

  useEffect(() => {
    let live = true
    api
      .overview(month)
      .then((d) => {
        if (!live) return
        setData(d)
        if (!month) {
          tabCache.set("overview", d)
          tabCache.set("sidebar", { accounts: d.accounts, uncategorized: d.uncategorized, last_sync_label: d.last_sync_label })
        }
        setError(null)
      })
      .catch((e: Error) => live && setError(e.message))
    return () => {
      live = false
    }
  }, [month, version])

  // Keep ?month= in the address bar so reloads and links keep the month.
  useEffect(() => {
    const url = new URL(location.href)
    if (month) url.searchParams.set("month", month)
    else url.searchParams.delete("month")
    history.replaceState(null, "", url)
  }, [month])

  useEffect(() => {
    const t = setTimeout(() => setDebounced(query), 250)
    return () => clearTimeout(t)
  }, [query])

  const toggleDemo = useCallback(() => {
    setDemo(!isDemo())
    setDemoState(isDemo())
  }, [])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault()
        search.current?.focus()
      }
      // ⌘⇧H hides or shows the numbers.
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "h") {
        e.preventDefault()
        toggleDemo()
      }
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [toggleDemo])

  useEffect(() => {
    if (!toast) return
    const t = setTimeout(() => setToast(null), 4000)
    return () => clearTimeout(t)
  }, [toast])

  const refresh = useCallback((message?: string) => {
    if (message) setToast(message)
    setVersion((v) => v + 1)
  }, [])

  const run = useCallback(
    async (p: Promise<{ message: string }>) => {
      try {
        refresh((await p).message)
        return true
      } catch (e) {
        setToast((e as Error).message)
        return false
      }
    },
    [refresh],
  )

  const sync = async () => {
    setSyncing(true)
    try {
      const r = await api.sync()
      refresh(r.message)
    } catch (e) {
      setToast((e as Error).message)
    } finally {
      setSyncing(false)
    }
  }

  if (error && !data) {
    return (
      <div className="main">
        <h1>Couldn't load your overview</h1>
        <p className="muted">{error}. Is the Rust server running on port 3000?</p>
        <button className="btn-accent" onClick={() => refresh()}>
          Try again
        </button>
      </div>
    )
  }
  if (!data) {
    return (
      <div className="shell">
        <div className="side" />
        <div className="main">
          <div className="skeleton" style={{ height: 40, width: 360 }} />
          <div className="skeleton" style={{ height: 110 }} />
          <div className="skeleton" style={{ height: 320 }} />
        </div>
      </div>
    )
  }

  const page = route[0] ?? ""
  const props: PageProps = { o: data, version, run, query: debounced, onChanged: refresh }
  const current = monthKey(data.month.start)
  const thisMonth = monthKey(data.today)
  const searchBox = (
    <label className="search">
      <ISearch />
      <input
        ref={search}
        type="search"
        aria-label="Search transactions"
        placeholder={page === "rules" ? "Filter rules" : "Search merchants, notes, trips"}
        value={query}
        onChange={(e) => {
          setQuery(e.target.value)
          if (page !== "" && page !== "transactions" && page !== "rules") location.hash = "#/transactions"
        }}
      />
      <kbd>⌘K</kbd>
    </label>
  )

  let body: React.ReactNode
  if (page === "transactions") {
    body = (
      <>
        <header className="head">
          <div className="head-left">
            <h1>Transactions</h1>
          </div>
          <div className="head-right">{searchBox}</div>
        </header>
        <Transactions full key={location.hash} accounts={data.accounts} categories={data.categories} uncategorized={data.uncategorized} query={debounced} version={version} onChanged={refresh} />
      </>
    )
  } else if (page === "trips" && route[1]) {
    body = <TripPage id={Number(route[1])} {...props} />
  } else if (page === "trips") {
    body = <TripsPage {...props} />
  } else if (page === "spending" && route[1]) {
    body = <SpendingCategory id={Number(route[1])} {...props} />
  } else if (page === "spending") {
    body = <SpendingPage {...props} />
  } else if (page === "income") {
    body = <IncomePage {...props} />
  } else if (page === "investments") {
    body = <InvestmentsPage {...props} />
  } else if (page === "hsa") {
    body = <HsaPage {...props} />
  } else if (page === "loans") {
    body = <LoansPage {...props} />
  } else if (page === "accounts" && route[1]) {
    body = <AccountPage id={route[1]} {...props} />
  } else if (page === "accounts") {
    body = <AccountsPage {...props} />
  } else if (page === "settings" && route[1] === "categories") {
    body = <CategoriesPage {...props} />
  } else if (page === "settings") {
    body = <SettingsPage {...props} />
  } else if (page === "recurring") {
    body = <RecurringPage {...props} />
  } else if (page === "rules") {
    body = <RulesPage {...props} search={searchBox} />
  } else {
    body = (
      <>
        <header className="head">
          <div className="head-left">
            <h1>Overview</h1>
            <div className="month-switch">
              <button className="icon-btn" aria-label="Previous month" onClick={() => setMonth(addMonths(current, -1))}>
                <IPrev />
              </button>
              <span>{data.month.label}</span>
              <button
                className="icon-btn"
                aria-label="Next month"
                disabled={current >= thisMonth}
                onClick={() => {
                  const next = addMonths(current, 1)
                  setMonth(next >= thisMonth ? undefined : next)
                }}
              >
                <INext />
              </button>
            </div>
          </div>
          <div className="head-right">
            {searchBox}
            {data.uncategorized > 0 && (
              <a className="btn-accent" href="#/transactions?category=none" onClick={() => setQuery("")}>
                Review {data.uncategorized} uncategorized
              </a>
            )}
          </div>
        </header>
        <Kpis o={data} />
        <div className="row">
          <NetWorthCard o={data} />
          <MonthCard o={data} />
        </div>
        <div className="row">
          <InvestmentsCard o={data} />
          <UpcomingCard o={data} />
        </div>
        <Transactions accounts={data.accounts} categories={data.categories} uncategorized={data.uncategorized} query={debounced} version={version} onChanged={refresh} />
      </>
    )
  }

  return (
    <div className="shell">
      <Sidebar page={page} accounts={data.accounts} uncategorized={data.uncategorized} lastSync={data.last_sync_label} syncing={syncing} onSync={sync} demo={demo} onToggleDemo={toggleDemo} />
      <main className="main" key={demo ? "demo" : "real"}>
        {demo && (
          <div className="demo-banner" role="status">
            Demo mode: amounts are hidden.{" "}
            <button className="link-btn" onClick={toggleDemo}>
              Show numbers
            </button>
          </div>
        )}
        {body}
      </main>
      {toast && (
        <div className="app-toast" role="status">
          {toast}
        </div>
      )}
    </div>
  )
}
