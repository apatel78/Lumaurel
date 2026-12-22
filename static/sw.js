// Service worker: makes the home screen app open instantly and work offline.
//
// - The stylesheet and script come from the server when it answers within a second (so a
//   change shows on the next load), else from this device's cache. Icons come from the cache.
// - Pages always load from the server when online. A copy of each page you open is kept on
//   this device, so without a connection you see it as it was, with an "Offline" bar.
// - Saved pages are deleted when you sign out or your session ends.
// - Changes (forms, category taps) always need the server; nothing is queued offline.
const VERSION = "v11"
const APP = `lumaurel-app-${VERSION}`
const PAGES = "lumaurel-pages"
const MAX_PAGES = 40
const APP_FILES = ["/app.css", "/app.js", "/theme.js", "/icon.svg", "/offline.html", "/apple-touch-icon.png", "/manifest.webmanifest"]
// Never saved: sign-in pages, machine endpoints, downloads, and Plaid's return page.
const NEVER_SAVE = /^\/(login|logout|setup|recover|enroll|api|plaid-oauth|settings\/export|settings\/security)(\/|$)/

self.addEventListener("install", (e) => {
  e.waitUntil(caches.open(APP).then((c) => c.addAll(APP_FILES)).then(() => self.skipWaiting()))
})

self.addEventListener("activate", (e) => {
  e.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((k) => (k.startsWith("lumaurel-app-") || k.startsWith("budget-")) && k !== APP).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  )
})

self.addEventListener("message", (e) => {
  if (e.data === "clear-pages") e.waitUntil(caches.delete(PAGES))
})

self.addEventListener("fetch", (e) => {
  const req = e.request
  const url = new URL(req.url)
  if (url.origin !== self.location.origin) return
  if (req.mode === "navigate") return e.respondWith(page(req, url))
  if (req.method === "GET" && FRESH_FIRST.includes(url.pathname)) return e.respondWith(freshFirst(req))
  if (req.method === "GET" && isAppFile(url.pathname)) return e.respondWith(appFile(e, req))
  // Everything else (form posts, API calls) goes straight to the server.
})

function isAppFile(path) {
  return APP_FILES.includes(path) || path.startsWith("/icons/") || path.startsWith("/splash/")
}

// The server's copy if it answers within a second, else the cached one.
const FRESH_FIRST = ["/app.css", "/app.js", "/theme.js"]
async function freshFirst(req) {
  const cache = await caches.open(APP)
  const fresh = fetch(req).then((res) => {
    if (res.ok) cache.put(req, res.clone())
    return res
  })
  const slow = new Promise((resolve) => setTimeout(resolve, 1000))
  const first = await Promise.race([fresh.catch(() => null), slow.then(() => null)])
  if (first) return first
  return (await cache.match(req, { ignoreSearch: true })) ?? fresh
}

// Cached copy right away, refreshed in the background for next time.
async function appFile(e, req) {
  const cache = await caches.open(APP)
  const hit = await cache.match(req, { ignoreSearch: true })
  const fresh = fetch(req).then((res) => {
    if (res.ok) cache.put(req, res.clone())
    return res
  })
  if (hit) {
    e.waitUntil(fresh.catch(() => {}))
    return hit
  }
  return fresh
}

async function page(req, url) {
  if (req.method !== "GET") {
    if (url.pathname === "/logout") await caches.delete(PAGES)
    try {
      return await fetch(req)
    } catch {
      // Back onto an import step can't send the file again. Start over instead of claiming to be offline.
      if (self.navigator.onLine && url.pathname.startsWith("/settings/import")) return Response.redirect("/settings/import", 303)
      return offlinePage()
    }
  }
  let res
  try {
    res = await fetch(req)
  } catch {
    return (await savedPage(req)) || offlinePage()
  }
  const landed = new URL(res.url || req.url)
  // A redirect can't be read here (the browser follows it with a request of its own), so it's the sign-in page itself that says so.
  if (/^\/(login|recover)/.test(landed.pathname) && (res.ok || res.redirected)) {
    // Signed out or session ended: forget everything saved.
    await caches.delete(PAGES)
  } else if (res.ok && !res.redirected && !NEVER_SAVE.test(url.pathname) && (res.headers.get("content-type") || "").startsWith("text/html")) {
    await save(req, res.clone())
  }
  return res
}

async function save(req, res) {
  const cache = await caches.open(PAGES)
  const headers = new Headers({ "content-type": "text/html; charset=utf-8", "x-saved-at": new Date().toISOString() })
  await cache.put(req.url, new Response(await res.text(), { headers }))
  const keys = await cache.keys()
  for (const old of keys.slice(0, Math.max(0, keys.length - MAX_PAGES))) await cache.delete(old)
}

async function savedPage(req) {
  const cache = await caches.open(PAGES)
  const hit = await cache.match(req.url)
  if (!hit) return null
  const saved = new Date(hit.headers.get("x-saved-at") || Date.now())
  const when = saved.toLocaleString([], { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" })
  const html = (await hit.text()).replace(
    "<body>",
    `<body class="is-offline"><div class="offline-bar" role="status">Offline · showing this page, last updated ${when}</div>`,
  )
  return new Response(html, { headers: { "content-type": "text/html; charset=utf-8" } })
}

async function offlinePage() {
  return (await caches.match("/offline.html", { cacheName: APP })) || new Response("You're offline.", { status: 503 })
}
