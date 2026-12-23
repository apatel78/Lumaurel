import type { Msg, Overview } from "../api"

export interface PageProps {
  o: Overview
  /** Bumped after any change so pages re-fetch. */
  version: number
  /** Runs a change, shows its message, refreshes everything. Resolves false on error. */
  run: (p: Promise<Msg>) => Promise<boolean>
  /** The header search box. */
  query: string
  onChanged: (message: string, failed?: boolean, undo?: Msg["undo"]) => void
}
