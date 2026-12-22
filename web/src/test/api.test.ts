// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { api } from "../api"

type Call = { url: string; init: RequestInit }
let calls: Call[] = []
const reply = (status: number, body: unknown) => vi.fn(async (url: string, init: RequestInit) => {
  calls.push({ url, init })
  return new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } })
})

beforeEach(() => {
  calls = []
})
afterEach(() => vi.unstubAllGlobals())

describe("writes", () => {
  it("send urlencoded forms asking for JSON, with repeated ids", async () => {
    vi.stubGlobal("fetch", reply(200, { ok: true, message: "Created Austin.", id: 3 }))
    const r = await api.createTrip({ name: "Austin", start_date: "2026-10-29", ids: ["a", "b"] })
    expect(r.message).toBe("Created Austin.")
    const { url, init } = calls[0]
    expect(url).toBe("/api/v1/trips")
    expect(init.method).toBe("POST")
    expect(init.credentials).toBe("same-origin")
    expect((init.headers as Record<string, string>).Accept).toBe("application/json")
    expect(String(init.body)).toBe("name=Austin&start_date=2026-10-29&ids=a&ids=b")
  })
  it("leave out missing fields and send checkboxes as 1 or 0", async () => {
    vi.stubGlobal("fetch", reply(200, { ok: true, message: "Saved." }))
    await api.updateAccount("id1", { display_name: "Loan", account_type: "loan", hidden: false, include_in_spending: true })
    expect(String(calls[0].init.body)).toBe("display_name=Loan&account_type=loan&hidden=0&include_in_spending=1")
    await api.updateAccount("id1", { display_name: "Loan" })
    expect(String(calls.pop()!.init.body)).toBe("display_name=Loan")
    await api.saveRecurring(null, { name: "Gym", active: false, category_id: null })
    expect(String(calls[1].init.body)).toBe("name=Gym&active=0")
  })
  it("surface the server's message when it says no", async () => {
    vi.stubGlobal("fetch", reply(422, { error: "Pick a category" }))
    await expect(api.saveRule(null, { pattern: "X" })).rejects.toThrow("Pick a category")
  })
  it("fall back to the status when there's no message", async () => {
    vi.stubGlobal("fetch", reply(500, {}))
    await expect(api.deleteTrip(1)).rejects.toThrow("500")
  })
  it("target the right endpoints", async () => {
    vi.stubGlobal("fetch", reply(200, { ok: true, message: "" }))
    await api.rename("t1", "Rent", "merchant")
    await api.setLimit(4, "2026-12", "400")
    await api.archiveCategory(9, true)
    await api.recordBalance("acc", "100", "2026-12-01")
    expect(calls.map((c) => c.url)).toEqual(["/api/v1/transactions/t1/rename", "/spending/limits", "/settings/categories/9/archive", "/accounts/acc/balances"])
    expect(String(calls[0].init.body)).toBe("name=Rent&scope=merchant")
    expect(String(calls[2].init.body)).toBe("archived=1")
  })
})

describe("reads", () => {
  it("send you to sign in when the session is gone", async () => {
    vi.stubGlobal("fetch", reply(401, {}))
    const assign = vi.fn()
    vi.stubGlobal("location", { ...location, set href(v: string) { assign(v) } })
    await expect(api.overview()).rejects.toThrow("Signed out")
    expect(assign).toHaveBeenCalledWith("/login")
  })
  it("pass filters as query parameters, skipping empty ones", async () => {
    vi.stubGlobal("fetch", reply(200, { rows: [] }))
    await api.transactions({ q: "uber", category: undefined, account: "" })
    await api.investments("1Y", undefined)
    await api.spending("2026-11")
    expect(calls.map((c) => c.url)).toEqual(["/api/v1/transactions?q=uber", "/api/v1/investments?p=1Y", "/api/v1/spending?month=2026-11"])
  })
})
