// The few interactive bits on the server pages (sign-in, connections, security,
// import): passkeys, Plaid Link, toasts, copy and confirm buttons. The main
// screens are the React app in web/.
(() => {
  "use strict"

  // ---- Helpers -------------------------------------------------------------
  const $ = (sel, root = document) => root.querySelector(sel)
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel))

  // keepalive: the request outlives the page, so leaving mid-way doesn't hang up on the server.
  async function postJSON(url, body, keepalive) {
    const res = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json" },
      body: JSON.stringify(body || {}),
      credentials: "same-origin",
      keepalive: !!keepalive,
    })
    const json = await res.json().catch(() => ({}))
    if (!res.ok) throw new Error(json.error || `Request failed (${res.status})`)
    return json
  }

  function fromB64(s) {
    const b64 = s.replace(/-/g, "+").replace(/_/g, "/").padEnd(Math.ceil(s.length / 4) * 4, "=")
    return Uint8Array.from(atob(b64), (ch) => ch.charCodeAt(0)).buffer
  }

  function toB64(buf) {
    let s = ""
    new Uint8Array(buf).forEach((b) => (s += String.fromCharCode(b)))
    return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "")
  }

  // ---- Passkeys ------------------------------------------------------------
  // The server sends WebAuthn options with base64url strings; the browser needs
  // ArrayBuffers, and the answer goes back as JSON.
  function creationOptions(o) {
    return {
      ...o,
      challenge: fromB64(o.challenge),
      user: { ...o.user, id: fromB64(o.user.id) },
      excludeCredentials: (o.excludeCredentials || []).map((c) => ({ ...c, id: fromB64(c.id) })),
    }
  }

  function requestOptions(o) {
    return { ...o, challenge: fromB64(o.challenge), allowCredentials: (o.allowCredentials || []).map((c) => ({ ...c, id: fromB64(c.id) })) }
  }

  function serialize(c) {
    const r = c.response
    const response = { clientDataJSON: toB64(r.clientDataJSON) }
    if (r.attestationObject) {
      response.attestationObject = toB64(r.attestationObject)
      response.transports = r.getTransports ? r.getTransports() : []
    } else {
      response.authenticatorData = toB64(r.authenticatorData)
      response.signature = toB64(r.signature)
      if (r.userHandle) response.userHandle = toB64(r.userHandle)
    }
    return { id: c.id, rawId: toB64(c.rawId), type: c.type, response, extensions: c.getClientExtensionResults() }
  }

  async function runPasskey(box, button) {
    const error = $("[data-passkey-error]", box)
    const fail = (m) => error && (error.textContent = m)
    if (error) error.textContent = ""
    if (!window.PublicKeyCredential) return fail("This browser doesn't support passkeys")
    button.disabled = true
    button.setAttribute("aria-busy", "true")
    try {
      const extra = box.dataset.extra ? JSON.parse(box.dataset.extra) : {}
      const { options } = await postJSON(box.dataset.optionsUrl, extra)
      const o = options.publicKey || options
      const credential = box.dataset.mode === "create"
        ? await navigator.credentials.create({ publicKey: creationOptions(o) })
        : await navigator.credentials.get({ publicKey: requestOptions(o) })
      const body = { ...extra, credential: serialize(credential) }
      const label = $("[data-passkey-label]", box)
      if (label) body.device_label = label.value
      const remember = $("[data-passkey-remember]", box)
      if (remember) body.remember = remember.checked
      const result = await postJSON(box.dataset.verifyUrl, body)
      window.location.assign(result.redirect || "/")
    } catch (e) {
      if (e.name === "NotAllowedError") fail(box.dataset.mode === "create" ? "Cancelled or timed out. Try again" : "Cancelled, timed out, or this device has no passkey for this app. Try again, or use a recovery code")
      else if (e.name === "InvalidStateError") fail("This device already has a passkey for this app")
      else fail(e.message || "Something went wrong")
    } finally {
      button.disabled = false
      button.removeAttribute("aria-busy")
    }
  }

  // ---- Plaid Link (loaded from Plaid's CDN only when needed) -----------------
  function loadPlaid() {
    if (window.Plaid) return Promise.resolve()
    return new Promise((resolve, reject) => {
      const s = document.createElement("script")
      s.src = "https://cdn.plaid.com/link/v2/stable/link-initialize.js"
      s.onload = resolve
      s.onerror = () => reject(new Error("Could not load Plaid Link"))
      document.head.appendChild(s)
    })
  }

  // Which link Plaid's window was opened for. Some banks sign you in on their own site and come back to another page
  // (templates/plaid_oauth.html), so it's kept for that page too.
  const PLAID_KEY = "plaidLink"
  const savedPlaid = () => { try { return JSON.parse(sessionStorage.getItem(PLAID_KEY)) } catch (_) { return null } }
  const linkedPlaid = () => $$("[data-plaid][data-connection]").map((b) => ({ connection: b.dataset.connection, doneUrl: b.dataset.doneUrl, institution: b.dataset.institution }))

  // `box` shows what happens; `link` is what it's for: { token, tokenUrl, doneUrl, connection, linked }.
  async function startPlaid(box, link, receivedRedirectUri) {
    const back = $("[data-oauth]") === box
    const fail = (m) => { const e = $("[data-plaid-error]", box); if (e) { e.className = "danger"; e.textContent = m } }
    await loadPlaid()
    // A bank that already has a Plaid link: linking it again makes a second copy of every account, so offer to add
    // accounts to that one instead (a second sign-in at the bank can still go ahead).
    let asked = false
    const again = async (name) => {
      const existing = !link.connection && !asked && name && (link.linked || []).find((l) => l.institution === name)
      if (!existing) return false
      asked = true
      const msg = `${name} is already linked through Plaid. Linking it again adds a second copy of its accounts.\nTo share accounts you left out, add them to the link you have.`
      const answer = window.lumaurelConfirm
        ? await window.lumaurelConfirm(msg, { confirm: "Add accounts", danger: false, alt: "Link again anyway" })
        : window.confirm(msg)
      if (answer === "alt") return false
      if (answer === true) await openPlaid(box, { ...link, connection: existing.connection, doneUrl: existing.doneUrl })
      else if (back) window.location.assign("/settings/connections")
      return true
    }
    const handler = window.Plaid.create({
      token: link.token,
      receivedRedirectUri,
      // Ask as soon as the bank is picked, before you sign in to it.
      onEvent: async (event, metadata) => {
        const name = metadata?.institution_name
        if (event !== "SELECT_INSTITUTION" || asked || link.connection || !(link.linked || []).some((l) => l.institution === name)) return
        handler.exit({ force: true })
        if (!(await again(name))) handler.open()
      },
      onSuccess: async (publicToken, metadata) => {
        const name = metadata?.institution?.name || ""
        if (await again(name)) return
        // Saving the link and downloading its accounts takes a while: say so, and keep the other
        // buttons from starting something on top of it.
        const note = $("[data-plaid-error]", box)
        markBusy($("[data-plaid-open]", box), "Connecting…")
        if (note) { note.className = "muted"; note.textContent = "Downloading your accounts from Plaid. This can take a minute" }
        try {
          // keepalive: leaving the page now doesn't stop the link from being saved.
          const res = await postJSON(link.doneUrl, { public_token: publicToken, institution: name || undefined }, true)
          sessionStorage.removeItem(PLAID_KEY)
          window.location.assign(res.redirect || "/settings/connections")
        } catch (e) {
          idle()
          fail(e.message)
        }
      },
      onExit: (err) => {
        if (err) return fail(err.display_message || err.error_message || "Plaid closed")
        // Closed without finishing: the page you came back to has nothing else on it.
        if (back && !asked) window.location.assign("/settings/connections")
      },
    })
    handler.open()
  }

  async function openPlaid(box, link) {
    link = link || { tokenUrl: box.dataset.tokenUrl, doneUrl: box.dataset.doneUrl, connection: box.dataset.connection, linked: linkedPlaid() }
    const note = $("[data-plaid-error]", box)
    if (note) note.textContent = ""
    try {
      const { linkToken } = await postJSON(link.tokenUrl, { connection_id: link.connection || undefined })
      link = { ...link, token: linkToken }
      try { sessionStorage.setItem(PLAID_KEY, JSON.stringify(link)) } catch (_) {}
      await startPlaid(box, link)
    } catch (e) {
      if (note) { note.className = "danger"; note.textContent = e.message }
    }
  }

  // ---- Toasts: hide after a few seconds ------------------------------------
  function armToasts(root = document) {
    $$(".toast[data-toast]", root).forEach((t) => {
      if (t.dataset.armed) return
      t.dataset.armed = "1"
      setTimeout(() => t.remove(), Number(t.dataset.toast) || 4500)
    })
  }

  // ---- Events ------------------------------------------------------------------
  document.addEventListener("click", (e) => {
    const t = e.target
    const pk = t.closest("[data-passkey-run]")
    if (pk) {
      e.preventDefault()
      return runPasskey(pk.closest("[data-passkey]"), pk)
    }
    const plaid = t.closest("[data-plaid-open]")
    if (plaid) {
      e.preventDefault()
      return openPlaid(plaid.closest("[data-plaid]"))
    }
    const show = t.closest("[data-show]")
    const target = show && document.getElementById(show.dataset.show)
    if (target) {
      e.preventDefault()
      target.hidden = false
      return target.scrollIntoView({ behavior: "smooth", block: "start" })
    }
    if (t.closest("[data-toast-close]")) return t.closest(".toast")?.remove()
    const copy = t.closest("[data-copy]")
    if (copy) {
      navigator.clipboard.writeText(copy.dataset.copy).then(() => {
        const old = copy.textContent
        copy.textContent = "Copied"
        setTimeout(() => (copy.textContent = old), 1500)
      }, () => (copy.textContent = "Couldn't copy. Select the text instead"))
      return
    }
  })

  document.addEventListener("submit", (e) => {
    const form = e.target
    if (!navigator.onLine && (form.method || "").toLowerCase() === "post") {
      e.preventDefault()
      e.stopImmediatePropagation()
      return errorToast(OFFLINE_MESSAGE)
    }
    if (form.getAttribute("action") === "/logout") {
      forgetSavedPages()
      try { sessionStorage.clear() } catch {}
    }
    // Ask first, in the app's own popup (web/src/confirm.ts, loaded by shell.js), then submit.
    if (form.dataset.confirm && !form.dataset.confirmed) {
      e.preventDefault()
      e.stopImmediatePropagation()
      const submitter = e.submitter
      const label = (submitter && submitter.textContent.trim()) || "OK"
      const ask = window.lumaurelConfirm
        ? window.lumaurelConfirm(form.dataset.confirm, { confirm: label })
        : Promise.resolve(window.confirm(form.dataset.confirm))
      ask.then((yes) => {
        if (!yes) return
        form.dataset.confirmed = "1"
        form.requestSubmit(submitter || undefined)
        delete form.dataset.confirmed
      })
      return
    }
    // Another long request now would replace this page's one, and you'd never see how that went.
    if (document.body.dataset.busy && form.querySelector("[data-busy]")) {
      e.preventDefault()
      e.stopImmediatePropagation()
      return
    }
    keepTyped(form)
    const busy = e.submitter?.dataset.busy && e.submitter
    if (busy) {
      // At once, not with the button below: a second press in between would send it twice (a setup token works once).
      document.body.dataset.busy = "1"
      setTimeout(() => markBusy(busy, busy.dataset.busy), 0)
      if (form.hasAttribute("data-keepalive")) {
        e.preventDefault()
        submitKeepalive(form)
      }
    }
  }, true)

  // ---- Downloads ---------------------------------------------------------------
  // The page stays while the file is made, so the button says so until the file's cookie arrives.
  // A date box that isn't shown must not stop the form, or be sent with it.
  const hiddenDates = (form) => form.querySelectorAll(".export-custom").forEach((l) => (l.querySelector("input").disabled = getComputedStyle(l).display === "none"))
  document.querySelectorAll("form[data-download]").forEach((form) => {
    hiddenDates(form)
    form.addEventListener("change", () => hiddenDates(form))
  })
  // Back can bring the choices back after the page has loaded.
  window.addEventListener("pageshow", () => document.querySelectorAll("form[data-download]").forEach(hiddenDates))
  document.addEventListener("submit", (e) => {
    const form = e.target
    if (!form.matches?.("form[data-download]")) return
    const button = form.querySelector("button")
    // Still there for the keyboard while it waits; a second press does nothing.
    if (button.getAttribute("aria-disabled") === "true") return e.preventDefault()
    const ticket = Date.now().toString(36)
    let field = form.querySelector("[name=ticket]")
    if (!field) {
      field = Object.assign(document.createElement("input"), { type: "hidden", name: "ticket" })
      form.append(field)
    }
    field.value = ticket
    form.querySelector("[role=alert]")?.remove()
    const text = button.textContent
    const started = Date.now()
    const status = form.querySelector("[role=status]")
    button.setAttribute("aria-disabled", "true")
    button.textContent = status.textContent = "Preparing…"
    const timer = setInterval(() => {
      if (!document.cookie.includes(`lumaurel_export_${ticket}=`) && Date.now() - started < 60_000) return
      clearInterval(timer)
      button.removeAttribute("aria-disabled")
      button.textContent = text
      status.textContent = ""
    }, 250)
  })

  // ---- Long requests (connect, history download) -------------------------------
  // The pressed button says what's happening; every other busy button (and the sidebar's Sync
  // now, web/src/shell.tsx) waits until the page has its answer.
  function markBusy(button, text) {
    document.body.dataset.busy = "1"
    $$("[data-busy], [data-plaid-open]").forEach((b) => {
      if (b.dataset.idle === undefined) b.dataset.idle = b.textContent
      b.disabled = true
    })
    if (button) button.textContent = text
    document.dispatchEvent(new CustomEvent("lumaurel:busy"))
  }

  function idle() {
    delete document.body.dataset.busy
    $$("[data-busy], [data-plaid-open]").forEach((b) => {
      if (b.dataset.idle !== undefined) { b.textContent = b.dataset.idle; delete b.dataset.idle }
      b.disabled = false
    })
    document.dispatchEvent(new CustomEvent("lumaurel:idle"))
  }

  // Forms marked data-keepalive send their request so it outlives the page: closing the tab or
  // going elsewhere mid-way doesn't hang up on the server (for SimpleFIN, a setup token can only
  // be claimed once, so a cut-off claim would waste it). Then the page opens again, which shows how
  // it went.
  async function submitKeepalive(form) {
    try {
      const res = await fetch(form.action, {
        method: "POST",
        body: new URLSearchParams(new FormData(form)),
        credentials: "same-origin",
        keepalive: true,
        // Following the redirect here would load the page and use up its message before you saw it.
        redirect: "manual",
      })
      if (res.type !== "opaqueredirect" && !res.ok) {
        idle()
        return errorToast(`Something went wrong (${res.status}). Try again`)
      }
      window.location.assign(form.action)
    } catch (_) {
      idle()
      errorToast(navigator.onLine ? "Couldn't reach the app. Try again" : OFFLINE_MESSAGE)
    }
  }

  // Back to a page left mid-request: the browser shows it as it was, busy buttons and all.
  window.addEventListener("pageshow", (e) => { if (e.persisted) idle() })

  const OFFLINE_MESSAGE = "You're offline. Changes need a connection"
  function errorToast(message) {
    const toasts = $("#toasts")
    if (!toasts) return
    const div = document.createElement("div")
    div.className = "toast error"
    div.dataset.toast = "6000"
    const p = document.createElement("p")
    p.textContent = message
    div.appendChild(p)
    toasts.appendChild(div)
    armToasts()
  }

  // ---- Home screen app ----------------------------------------------------------
  // The service worker (sw.js) keeps app files and recently opened pages on this device.
  const standalone = window.matchMedia("(display-mode: standalone)").matches || navigator.standalone === true
  if ("serviceWorker" in navigator) {
    window.addEventListener("load", () => navigator.serviceWorker.register("/sw.js").catch(() => {}))
  }
  function forgetSavedPages() {
    navigator.serviceWorker?.controller?.postMessage("clear-pages")
  }
  // A saved page shown offline reloads itself once the connection is back.
  window.addEventListener("online", () => {
    if (document.body.classList.contains("is-offline")) window.location.reload()
  })

  // Cards that fold away stay open or closed the way you left them.
  function rememberFolds() {
    document.querySelectorAll("details[data-remember]").forEach((d) => {
      const key = "lumaurel-fold-" + d.dataset.remember
      try { const v = localStorage.getItem(key); if (v) d.open = v === "open" } catch (_) {}
      // The browser also says "toggle" for a card that simply starts open; only a change of yours is kept.
      let was = d.open
      d.addEventListener("toggle", () => { if (d.open === was) return; was = d.open; try { localStorage.setItem(key, d.open ? "open" : "closed") } catch (_) {} })
    })
  }

  // What you typed comes back when it was refused: the page is loaded again, and typing (or finding a long setup
  // token) twice is no fun. Never a file, and only until the next page.
  const TYPED = "typed-form"
  function keepTyped(form) {
    if (!form.matches("[data-token-form], [data-keep-typed]")) return
    const typed = $$("input, select, textarea", form).filter((f) => f.name && !["file", "hidden", "checkbox"].includes(f.type) && (f.type !== "radio" || f.checked)).map((f) => [f.name, f.value])
    try { sessionStorage.setItem(TYPED, JSON.stringify({ action: form.getAttribute("action"), typed })) } catch (_) {}
  }
  function restoreTyped() {
    let kept = null
    try { kept = JSON.parse(sessionStorage.getItem(TYPED)); sessionStorage.removeItem(TYPED) } catch (_) {}
    if (!kept || !$(".toast.error, .toast.danger, .toast.alert")) return
    const form = $$("[data-token-form], [data-keep-typed]").find((f) => f.getAttribute("action") === kept.action)
    if (!form) return
    for (const [name, value] of kept.typed) {
      const field = form.elements[name]
      if (!field || !value) continue
      field.value = value
      const one = field instanceof RadioNodeList ? [...field].find((f) => f.checked) : field
      one?.dispatchEvent(new Event("change", { bubbles: true }))
    }
    const hidden = form.closest("[hidden]")
    if (hidden) hidden.hidden = false
    const fold = form.closest("details")
    if (fold) fold.open = true
  }

  document.addEventListener("DOMContentLoaded", () => {
    armToasts()
    restoreTyped()
    rememberFolds()
    // On the sign-in page: the home screen app is on your own phone, so suggest staying signed in.
    const remember = $("[data-passkey-remember]")
    if (remember && standalone) remember.checked = true
    const oauth = $("[data-plaid][data-oauth]")
    if (oauth) {
      const link = savedPlaid()
      const fail = (m) => { const e = $("[data-plaid-error]", oauth); if (e) e.textContent = m }
      if (!link?.token) fail("Start again from Connections")
      else startPlaid(oauth, link, window.location.href).catch((err) => fail(err.message))
    }
  })
})()
