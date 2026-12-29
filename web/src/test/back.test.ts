// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest"
import { closeOnBack, keepPlaces, setAddress } from "../back"

const wait = (ms = 60) => new Promise((done) => setTimeout(done, ms))

describe("the Back button", () => {
  beforeEach(async () => {
    await wait()
    location.hash = "#/transactions"
    await wait()
  })

  it("closes what's open, topmost first, and stays on the page", async () => {
    const [panel, question] = [vi.fn(), vi.fn()]
    closeOnBack(panel)
    closeOnBack(question)
    await wait()
    history.back()
    await wait()
    expect([panel.mock.calls.length, question.mock.calls.length]).toEqual([0, 1])
    history.back()
    await wait()
    expect(panel).toHaveBeenCalledTimes(1)
    expect(location.hash).toBe("#/transactions")
  })

  it("isn't used up by something you closed yourself", async () => {
    const close = vi.fn()
    location.hash = "#/spending"
    await wait()
    const closed = closeOnBack(close)
    await wait()
    closed()
    await wait()
    expect([location.hash, close.mock.calls.length]).toEqual(["#/spending", 0])
    history.back()
    await wait()
    expect(location.hash).toBe("#/transactions")
  })

  it("keeps the filters you picked while a sheet was open", async () => {
    const closed = closeOnBack(() => {})
    await wait()
    setAddress("#/transactions?q=market")
    closed()
    await wait()
    expect(location.hash).toBe("#/transactions?q=market")
    // And with Back.
    history.replaceState({ at: "x" }, "")
    closeOnBack(() => {})
    await wait()
    setAddress("#/transactions?q=cafe")
    history.back()
    await wait()
    expect(location.hash).toBe("#/transactions?q=cafe")
  })

  it("lets a link in what's open take you there", async () => {
    history.replaceState({ at: "x" }, "")
    const close = vi.fn()
    closeOnBack(close)
    await wait()
    location.hash = "#/accounts"
    await wait()
    expect([location.hash, close.mock.calls.length]).toEqual(["#/accounts", 1])
  })

  it("puts you back where you were on the page, and at the top of a new one", async () => {
    let y = 0
    Object.defineProperty(window, "scrollY", { configurable: true, get: () => y })
    window.scrollTo = vi.fn((_: unknown, to?: number) => void (y = to ?? 0)) as unknown as typeof window.scrollTo
    const places = keepPlaces()
    const go = () => places.arrive()
    window.addEventListener("hashchange", go)
    y = 700
    window.dispatchEvent(new Event("scroll"))
    location.hash = "#/trips"
    await wait()
    expect(y).toBe(0)
    history.back()
    await wait()
    expect(y).toBe(700)
    window.removeEventListener("hashchange", go)
    places.stop()
  })
})
