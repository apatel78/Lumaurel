// Applies the saved light/dark choice before the page draws (no flash). Loaded in <head>.
// The toggle is in the sidebar (web/src/theme.ts).
try {
  if (localStorage.getItem("lumaurel-theme") === "light") {
    document.documentElement.dataset.theme = "light"
    document.querySelector('meta[name="theme-color"]')?.setAttribute("content", "#f6f7f9")
  }
} catch {}

// Back arrows go back to where you came from, not always to the same parent page: Accounts → Connections
// → back is Accounts, Settings → Connections → back is Settings. Pages keep the arrow's own link as the
// fallback for when you opened the page directly. Used on every page (React app and server pages).
;(function () {
  var KEY = "lumaurel-trail"
  var MAX = 30
  var SKIP = /^\/(login|logout|setup|recover|enroll|settings\/import\/inspect)(\/|$)/
  function here() {
    return location.pathname + location.search + location.hash
  }
  // One page, whatever its query (?from=…, ?month=…): the part before any "?", in the path and in the hash.
  function pageOf(u) {
    var hash = u.indexOf("#")
    var path = (hash < 0 ? u : u.slice(0, hash)).split("?")[0]
    var rest = hash < 0 ? "" : u.slice(hash).split("?")[0]
    return path + rest
  }
  function load() {
    try {
      var t = JSON.parse(sessionStorage.getItem(KEY))
      return Array.isArray(t) ? t.filter(function (x) { return typeof x === "string" }) : []
    } catch (e) {
      return []
    }
  }
  function save(t) {
    try {
      sessionStorage.setItem(KEY, JSON.stringify(t.slice(-MAX)))
    } catch (e) {}
  }
  function record() {
    var cur = here()
    if (SKIP.test(location.pathname)) return
    var t = load()
    var n = t.length
    if (n && pageOf(t[n - 1]) === pageOf(cur)) t[n - 1] = cur
    else if (n > 1 && pageOf(t[n - 2]) === pageOf(cur)) {
      t.pop()
      t[t.length - 1] = cur
    } else t.push(cur)
    save(t)
  }
  // The last different page you were on, if it's one of ours.
  function previous() {
    var cur = pageOf(here())
    var t = load()
    for (var i = t.length - 1; i >= 0; i--) {
      var u = t[i]
      if (pageOf(u) !== cur && u.charAt(0) === "/" && u.charAt(1) !== "/") return { url: u, index: i }
    }
    return null
  }
  window.lumaurelTrail = { record: record, previous: previous }
  record()
  window.addEventListener("hashchange", record)
  window.addEventListener("pageshow", record)
  document.addEventListener(
    "click",
    function (e) {
      if (e.defaultPrevented || e.button || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return
      var a = e.target && e.target.closest && e.target.closest("a.back-link, a[data-back]")
      if (!a) return
      var p = previous()
      if (!p) return
      e.preventDefault()
      var t = load().slice(0, p.index + 1)
      save(t)
      location.assign(p.url)
    },
    true,
  )
})()
