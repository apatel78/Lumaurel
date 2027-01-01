import { useCallback, useEffect, useRef, useState } from "react"
import { CATEGORY_MADE } from "./components/CategorySelect"
import { api, tabCache, type Msg, type Overview } from "./api"
import { InvestmentsCard, Kpis, MonthCard, NetWorthCard, GetStarted, UpcomingCard } from "./components/Cards"
import { Failed, Fresh } from "./components/Bits"
import { INext, IPrev, ISearch } from "./components/Icons"
import { usePhone } from "./components/Phone"
import { Sidebar } from "./components/Sidebar"
import { Toast, type ToastMessage } from "./components/Toast"
import { Transactions } from "./components/Transactions"
import { addMonths, isDemo, monthKey, nameTab, setDemo } from "./format"
import { SAMPLE_HELP, SAMPLE_TEXT, mayLeaveDemo, mayStartDemo, syncLockedDemo } from "./demo"
import { keepFocus } from "./focus"
import { keepPlaces } from "./back"
import { useSync } from "./syncStatus"
import { RecurringPage } from "./pages/Recurring"
import { RulesPage } from "./pages/Rules"
import { TripPage, TripsPage } from "./pages/Trips"
import type { PageProps } from "./pages/types"
import { AccountPage, AccountsPage } from "./pages/Accounts"
import { IncomePage } from "./pages/Income"
import { YearPage } from "./pages/Year"
import { HsaPage, InvestmentsPage, LoansPage } from "./pages/Investments"
import { CategoriesPage, GeneralPage, SettingsPage } from "./pages/Settings"
import { CategoryDetail, SpendingPage } from "./pages/Spending"

/** #/trips/3?x=1 → ["trips", "3"] */
const routeOf = () => location.hash.replace(/^#\/?/, "").split("?")[0].split("/").filter(Boolean)

/** What a #/transactions?… address searches for: null when it doesn't say (typing on another page goes there too). */
const searchOf = () => {
  const params = location.hash.split("?")[1]
  return routeOf()[0] === "transactions" && params ? (new URLSearchParams(params).get("q") ?? "") : null
}

export default function App() {
  const phone = usePhone()
  // visit: one more each time the address changes, by a link or Back (not when a page notes its own filters in it).
  const [{ route, visit }, setRoute] = useState(() => ({ route: routeOf(), visit: 0 }))
  const [month, setMonth] = useState<string | undefined>(() => new URLSearchParams(location.search).get("month")?.match(/^\d{4}-\d\d$/)?.[0])
  // The current month's overview from earlier in this tab, so pages draw at once and refresh after.
  const [data, setData] = useState<Overview | null>(() => (month ? null : tabCache.get<Overview>("overview")))
  const [error, setError] = useState<string | null>(null)
  const [version, setVersion] = useState(0)
  const [query, setQuery] = useState(() => searchOf() ?? "")
  const [debounced, setDebounced] = useState(query)
  const [toast, setToast] = useState<ToastMessage | null>(null)
  const [demo, setDemoState] = useState(isDemo)
  const search = useRef<HTMLInputElement>(null)
  const saving = useRef<Promise<void>>(Promise.resolve())

  useEffect(() => {
    const places = keepPlaces()
    const on = () => {
      setRoute((r) => ({ route: routeOf(), visit: r.visit + 1 }))
      const q = searchOf()
      if (q != null) {
        setQuery(q)
        setDebounced(q)
      }
      places.arrive()
      // The link you followed went away with its page: read on from the top of the new one.
      setTimeout(() => {
        if (!document.activeElement || document.activeElement === document.body) document.getElementById("content")?.focus({ preventScroll: true })
      }, 50)
    }
    window.addEventListener("hashchange", on)
    return () => {
      window.removeEventListener("hashchange", on)
      places.stop()
    }
  }, [])

  useEffect(() => {
    let live = true
    api
      .overview(month)
      .then((d) => {
        if (!live) return
        setData(d)
        if (!month) {
          tabCache.set("overview", d)
          tabCache.set("sidebar", { accounts: d.accounts, uncategorized: d.uncategorized, last_sync_label: d.last_sync_label, attention: d.attention, retrying: d.retrying, sample: d.sample })
        }
        setError(null)
      })
      .catch((e: Error) => live && setError(e.message))
    return () => {
      live = false
    }
  }, [month, version, demo])

  // Keep ?month= in the address bar so reloads and links keep the month.
  useEffect(() => {
    const url = new URL(location.href)
    if (month) url.searchParams.set("month", month)
    else url.searchParams.delete("month")
    history.replaceState(history.state, "", url)
    window.lumaurelTrail?.record()
  }, [month])

  useEffect(() => {
    const t = setTimeout(() => setDebounced(query), 250)
    return () => clearTimeout(t)
  }, [query])

  // Switching demo mode reloads the page's contents; put the focus back on the switch afterwards.
  const refocus = useRef(false)
  useEffect(() => {
    if (!data || !refocus.current) return
    refocus.current = false
    document.querySelector<HTMLElement>(".demo-toggle input")?.focus()
  }, [data])

  const toggleDemo = useCallback(async () => {
    // Turning it off puts real money on screen, maybe in front of whoever you're showing. If the
    // lock is on, that takes your passkey.
    const failed = (text: string) => setToast({ text, bad: true })
    if (!(await (isDemo() ? mayLeaveDemo(failed) : mayStartDemo(failed)))) return
    refocus.current = !!document.activeElement?.closest(".demo-toggle")
    setDemo(!isDemo())
    setDemoState(isDemo())
    // Demo mode is a different set of data, so an open account or trip doesn't exist there.
    const [section, id] = routeOf()
    if (id && section !== "settings") location.hash = `#/${section}`
    setMonth(undefined)
    tabCache.clear()
    setData(null)
  }, [])

  // If the server has this device locked into demo mode but the screen lost track, line them up again.
  useEffect(() => {
    syncLockedDemo().then((changed) => changed && location.reload())
  }, [])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault()
        if (search.current) search.current.focus()
        else {
          location.hash = "#/transactions"
          setTimeout(() => search.current?.focus(), 50)
        }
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

  useEffect(keepFocus, [])

  // Name the tab after the page, and don't carry a Rules filter into the transaction search.
  const section = route[0] ?? ""
  const last = useRef(section)
  useEffect(() => {
    // A page that says its own name (PageHead) has already.
    nameTab(document.querySelector(".main h1")?.textContent || (section ? (section === "hsa" ? "HSA" : section[0].toUpperCase() + section.slice(1)) : "Overview"))
    if (last.current !== section && (last.current === "rules" || section === "rules")) setQuery("")
    last.current = section
  }, [section, demo])

  const refresh = useCallback((message?: string, failed = false, undo?: Msg["undo"]) => {
    if (message) setToast({ text: message, bad: failed, undo })
    setVersion((v) => v + 1)
  }, [])

  const run = useCallback(
    async (p: Promise<Msg>) => {
      try {
        const r = await p
        refresh(r.message, false, r.undo)
        return true
      } catch (e) {
        setToast({ text: (e as Error).message, bad: true })
        return false
      }
    },
    [refresh],
  )
  // A menu made a category: every list of them needs it.
  useEffect(() => {
    const made = () => refresh()
    window.addEventListener(CATEGORY_MADE, made)
    return () => window.removeEventListener(CATEGORY_MADE, made)
  }, [refresh])
  const hideToast = useCallback(() => setToast(null), [])
  const undo = useCallback(
    (back: NonNullable<Msg["undo"]>) => {
      setToast(null)
      run(back())
    },
    [run],
  )
  const clearSearch = useCallback(() => {
    setQuery("")
    setDebounced("")
  }, [])

  // Here, in another tab, or before a reload: when it's over, show what it found.
  const { syncing, sync } = useSync({ running: data?.sync_running, onDone: (message, failed) => refresh(message, failed) })

  if (error && !data) {
    return (
      <div className="main">
        <h1>Couldn't load your overview</h1>
        <p className="muted">{error}. If you run Lumaurel yourself, check that its server is on.</p>
        <button className="btn-accent" onClick={() => refresh()}>
          Try again
        </button>
      </div>
    )
  }
  // A tab left open, or a walk between pages, shouldn't go on saying what was true hours ago.
  const asked = useRef(Date.now())
  useEffect(() => {
    const look = () => {
      if (document.visibilityState !== "visible" || Date.now() - asked.current < 60_000) return
      asked.current = Date.now()
      const inDemo = isDemo()
      api.sidebar().then((s) => isDemo() === inDemo && setData((d) => d && { ...d, last_sync_label: s.last_sync_label, attention: s.attention, retrying: s.retrying }), () => {})
    }
    look()
    document.addEventListener("visibilitychange", look)
    return () => document.removeEventListener("visibilitychange", look)
  }, [route[0]])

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

  // Shown at once, and saved one after another so the last one stays.
  const feature = (featured: (number | null)[]) => {
    setData((d) => d && { ...d, featured })
    const kept = tabCache.get<Overview>("overview")
    if (kept) tabCache.set("overview", { ...kept, featured })
    saving.current = saving.current.then(() => api.setFeatured(featured)).then(
      () => {},
      (e: Error) => refresh(e.message, true),
    )
  }

  const page = route[0] ?? ""
  const thisMonth = monthKey(data.today)
  const props: PageProps = { o: data, version, run, query: debounced, onChanged: refresh }
  // The month asked for, which may still be on its way: quick clicks count from there.
  const current = month ?? thisMonth
  const searchBox = (
    <label className="search">
      <ISearch />
      <input
        ref={search}
        type="search"
        aria-label="Search transactions"
        placeholder={page === "rules" ? "Filter rules" : "Search merchants, amounts, trips"}
        value={query}
        onChange={(e) => {
          setQuery(e.target.value)
          if (page !== "" && page !== "transactions" && page !== "rules") location.hash = "#/transactions"
        }}
      />
      <kbd>⌘K</kbd>
    </label>
  )

  const upcoming = <UpcomingCard o={data} />
  const investments = <InvestmentsCard o={data} />
  const latest = data.accounts.length > 0 && <Transactions accounts={data.accounts} categories={data.categories} uncategorized={data.uncategorized} query={debounced} onClearSearch={clearSearch} version={version} onChanged={refresh} />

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
        <Transactions full key={visit} today={data.today} accounts={data.accounts} categories={data.categories} uncategorized={data.uncategorized} query={debounced} onClearSearch={clearSearch} version={version} onChanged={refresh} />
      </>
    )
  } else if (page === "trips" && route[1]) {
    body = <TripPage key={route[1]} id={Number(route[1])} {...props} />
  } else if (page === "trips") {
    body = <TripsPage {...props} />
  } else if (page === "spending" && route[1] === "year") {
    body = <YearPage key="spending" kind="spending" {...props} />
  } else if (page === "spending" && route[1]) {
    body = <CategoryDetail key={`expense${route[1]}`} kind="expense" id={Number(route[1])} {...props} />
  } else if (page === "spending") {
    body = <SpendingPage {...props} />
  } else if (page === "income" && route[1] === "year") {
    body = <YearPage key="income" kind="income" {...props} />
  } else if (page === "income" && route[1]) {
    body = <CategoryDetail key={`income${route[1]}`} kind="income" id={Number(route[1])} {...props} />
  } else if (page === "income") {
    body = <IncomePage {...props} />
  } else if (page === "investments") {
    body = <InvestmentsPage {...props} />
  } else if (page === "hsa") {
    body = <HsaPage {...props} />
  } else if (page === "loans") {
    body = <LoansPage {...props} />
  } else if (page === "accounts" && route[1]) {
    body = <AccountPage key={route[1]} id={route[1]} {...props} />
  } else if (page === "accounts") {
    body = <AccountsPage {...props} />
  } else if (page === "settings" && route[1] === "general") {
    body = <GeneralPage {...props} />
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
            {data.accounts.length > 0 && (
              <div className="month-switch">
              <button className="icon-btn" aria-label="Previous month" onClick={() => setMonth(addMonths(current, -1))}>
                <IPrev />
              </button>
              <span>{data.month.label}</span>
              <button
                className="icon-btn"
                aria-label="Next month"
                aria-disabled={current >= thisMonth}
                onClick={() => {
                  if (current >= thisMonth) return
                  const next = addMonths(current, 1)
                  setMonth(next >= thisMonth ? undefined : next)
                }}
              >
                <INext />
              </button>
            </div>
            )}
          </div>
          {/* On a phone, search and To review are a tap away under Transactions. */}
          <div className="head-right wide-only">
            {data.accounts.length > 0 && searchBox}
            {data.uncategorized > 0 && (
              <a className="btn-accent" href="#/transactions?category=none" onClick={() => setQuery("")}>
                Review {data.uncategorized.toLocaleString()} uncategorized
              </a>
            )}
          </div>
        </header>
        {error && (
          <Failed
            error={error}
            retry={() => {
              setError(null)
              refresh()
            }}
          />
        )}
        {/* While searching, the results come straight under the search box. */}
        {!query.trim() && data.accounts.length === 0 && <GetStarted onDemo={toggleDemo} />}
        {!query.trim() && data.accounts.length > 0 && (
          <>
            {phone && current >= thisMonth && <Fresh o={data} />}
            <Kpis o={data} />
            <div className="row">
              <NetWorthCard o={data} />
              <MonthCard o={data} onFeatured={feature} />
            </div>
            {phone ? (
              <>
                {upcoming}
                {latest}
                {investments}
              </>
            ) : (
              <div className="row">
                {investments}
                {upcoming}
              </div>
            )}
          </>
        )}
        {(!phone || query.trim()) && latest}
      </>
    )
  }

  return (
    <div className="shell">
      <button type="button" className="skip" onClick={() => document.getElementById("content")?.focus()}>
        Skip to content
      </button>
      <Sidebar page={page} accounts={data.accounts} uncategorized={data.uncategorized} lastSync={data.last_sync_label} syncing={syncing} onSync={sync} demo={demo} onToggleDemo={toggleDemo} attention={data.attention} />
      <main className="main" id="content" tabIndex={-1} key={demo ? "demo" : "real"}>
        {demo && (
          <div className="demo-banner" role="status">
            Demo mode: everything here is made up.{" "}
            <button className="link-btn" onClick={toggleDemo}>
              Show real numbers
            </button>
          </div>
        )}
        {!demo && data.sample && (
          <div className="demo-banner" role="status">
            {SAMPLE_TEXT} <a href={SAMPLE_HELP}>Start with your own</a>
          </div>
        )}
        {page === "" && !!data.attention?.length && (
          <div className="demo-banner warn-banner" role="status">
            {data.attention.join(". ")}. {data.retrying && "Trying again within a day. "}
            <a href="/settings/connections">{data.retrying ? "See which" : "Open Connections"}</a>
          </div>
        )}
        {data.accounts.length === 0 && ["transactions", "spending", "income"].includes(page) && (
          <div className="demo-banner" role="status">
            Nothing to show yet. <a href="#/">Connect a bank or add an account</a> to start.
          </div>
        )}
        {body}
      </main>
      {/* Always here, so a screen reader hears what's put into it. */}
      <div className="sr-only" role="status">{toast && !toast.bad ? toast.text : ""}</div>
      <div className="sr-only" role="alert">{toast?.bad ? toast.text : ""}</div>
      {toast && <Toast toast={toast} onDone={hideToast} onUndo={undo} />}
    </div>
  )
}
