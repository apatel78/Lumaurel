// @vitest-environment jsdom
import { act } from "react"
import { createRoot, type Root } from "react-dom/client"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { GRACE_MS, POLL_MS, SYNC_KEY, SYNC_MAX_MS, parseMarker, startedAt, syncOver, toastMs, useSync } from "../syncStatus"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

describe("sync status rules", () => {
  it("reads only its own markers", () => {
    expect(parseMarker(null)).toBeNull()
    expect(parseMarker("not json")).toBeNull()
    expect(parseMarker('{"other":1}')).toBeNull()
    expect(parseMarker('{"started":5}')).toEqual({ started: 5 })
    expect(parseMarker('{"done":6,"message":"Synced"}')).toEqual({ done: 6, message: "Synced" })
  })
  it("counts a sync started in this browser as going only for a while", () => {
    expect(startedAt({ started: 1000 }, 1000 + SYNC_MAX_MS - 1)).toBe(1000)
    expect(startedAt({ started: 1000 }, 1000 + SYNC_MAX_MS)).toBeNull()
    expect(startedAt({ done: 1000 }, 1001)).toBeNull()
    expect(startedAt(null, 1)).toBeNull()
  })
  it("trusts the server's word, but not a 'not running' that may come before the run opened", () => {
    expect(syncOver(0, 60_000, true)).toBe(false)
    expect(syncOver(0, GRACE_MS - 1, false)).toBe(false)
    expect(syncOver(0, GRACE_MS, false)).toBe(true)
    // A server that doesn't say: wait it out.
    expect(syncOver(0, SYNC_MAX_MS - 1, undefined)).toBe(false)
    expect(syncOver(0, SYNC_MAX_MS, undefined)).toBe(true)
  })
  it("keeps long messages up longer, within bounds", () => {
    expect(toastMs("Synced")).toBe(4000)
    const both = "Used 16 of 16 SimpleFIN requests in the last 24 hours. Try again in 18 hours 40 minutes. Plaid is already up to date. Try again in 2 minutes"
    expect(toastMs(both)).toBeGreaterThan(6000)
    expect(toastMs("x".repeat(1000))).toBe(10_000)
  })
})

describe("useSync", () => {
  let el: HTMLDivElement
  let root: Root
  let state: { syncing: boolean; sync: () => Promise<void> }
  const onDone = vi.fn()
  function Probe({ running }: { running?: boolean }) {
    state = useSync({ running, onDone })
    return null
  }
  const render = (running?: boolean) => act(async () => root.render(<Probe running={running} />))
  const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "Content-Type": "application/json" } })

  beforeEach(() => {
    localStorage.clear()
    onDone.mockReset()
    el = document.createElement("div")
    document.body.append(el)
    root = createRoot(el)
  })
  afterEach(() => {
    act(() => root.unmount())
    el.remove()
    vi.useRealTimers()
    vi.unstubAllGlobals()
  })

  it("syncs, tells other tabs, and reports the server's answer", async () => {
    let answer!: (r: Response) => void
    const fetch = vi.fn(() => new Promise<Response>((r) => (answer = r)))
    vi.stubGlobal("fetch", fetch)
    await render()
    let pending!: Promise<void>
    await act(async () => void (pending = state.sync()))
    expect(state.syncing).toBe(true)
    expect(parseMarker(localStorage.getItem(SYNC_KEY))).toHaveProperty("started")
    // The request outlives the page, so a reload doesn't cut the sync off.
    expect((fetch.mock.calls[0] as unknown as [string, RequestInit])[1].keepalive).toBe(true)
    await act(async () => {
      answer(json({ status: "ok", message: "Synced. 3 new transactions" }))
      await pending
    })
    expect(state.syncing).toBe(false)
    expect(onDone).toHaveBeenCalledWith("Synced. 3 new transactions", false)
    expect(parseMarker(localStorage.getItem(SYNC_KEY))).toMatchObject({ message: "Synced. 3 new transactions" })
  })

  it("says when the sync couldn't be asked for at all", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ error: "Turn off demo mode" }), { status: 403 })))
    await render()
    await act(() => state.sync())
    expect(onDone).toHaveBeenCalledWith("Turn off demo mode", true)
    expect(state.syncing).toBe(false)
  })

  it("follows a sync another tab started until that tab has its answer", async () => {
    await render()
    expect(state.syncing).toBe(false)
    const tell = (value: unknown) =>
      act(async () => void window.dispatchEvent(new StorageEvent("storage", { key: SYNC_KEY, newValue: JSON.stringify(value) })))
    await tell({ started: Date.now() })
    expect(state.syncing).toBe(true)
    await tell({ done: Date.now(), message: "Synced. 1 new transaction" })
    expect(state.syncing).toBe(false)
    expect(onDone).toHaveBeenCalledWith("Synced. 1 new transaction", undefined)
  })

  it("after a reload mid-sync, shows it going and asks the server until it's over", async () => {
    vi.useFakeTimers()
    localStorage.setItem(SYNC_KEY, JSON.stringify({ started: Date.now() - 1000 }))
    let running = true
    const fetch = vi.fn(async () => json({ accounts: [], uncategorized: 0, last_sync_label: "now", sync_running: running }))
    vi.stubGlobal("fetch", fetch)
    await render(true)
    expect(state.syncing).toBe(true)
    await act(async () => void (await vi.advanceTimersByTimeAsync(POLL_MS * 2)))
    expect(fetch).toHaveBeenCalled()
    expect(state.syncing).toBe(true)
    running = false
    await act(async () => void (await vi.advanceTimersByTimeAsync(POLL_MS)))
    expect(state.syncing).toBe(false)
    // Over, with no message of its own: the page just refreshes.
    expect(onDone).toHaveBeenCalledWith()
    // And the next reload doesn't wait for it again.
    expect(startedAt(parseMarker(localStorage.getItem(SYNC_KEY)), Date.now())).toBeNull()
  })

  it("shows a sync started elsewhere (another device, the daily job) when the server says so", async () => {
    vi.useFakeTimers()
    let running = true
    vi.stubGlobal("fetch", vi.fn(async () => json({ accounts: [], uncategorized: 0, last_sync_label: "now", sync_running: running })))
    await render(false)
    expect(state.syncing).toBe(false)
    await render(true)
    expect(state.syncing).toBe(true)
    running = false
    // Not before the grace period: a run that's just starting may not show yet.
    await act(async () => void (await vi.advanceTimersByTimeAsync(POLL_MS)))
    expect(state.syncing).toBe(true)
    await act(async () => void (await vi.advanceTimersByTimeAsync(POLL_MS)))
    expect(state.syncing).toBe(false)
    expect(onDone).toHaveBeenCalledTimes(1)
  })
})
