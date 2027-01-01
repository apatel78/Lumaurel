import { vi } from "vitest"

// The tests' data is from 2026, and dates from another year are shown with it: without this they'd fail every January.
vi.useFakeTimers({ toFake: ["Date"], now: new Date("2026-12-31T12:00:00") })
