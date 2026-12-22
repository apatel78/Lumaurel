import { useCallback, useEffect, useState, type ReactNode } from "react"
import { Failed, Loading } from "./Bits"

/**
 * Loads a page's data, again whenever `deps` change. A slow answer to an earlier question never replaces a later one,
 * and a failure never sticks: what's on screen stays, with a "Try again" beside it.
 *
 * `waiting` is what to show while there's nothing yet; `trouble` goes under the page's heading.
 */
export function useLoad<T>(load: () => Promise<T>, deps: unknown[]) {
  const [d, setD] = useState<T | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [tries, setTries] = useState(0)
  useEffect(() => {
    let live = true
    load().then(
      (x) => {
        if (!live) return
        setD(x)
        setError(null)
      },
      (e: Error) => live && setError(e.message),
    )
    return () => {
      live = false
    }
    // `load` is new on every draw; `deps` say when it means something else.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...deps, tries])
  const retry = useCallback(() => {
    setError(null)
    setTries((n) => n + 1)
  }, [])
  const trouble: ReactNode = error ? <Failed error={error} retry={retry} /> : null
  return { d, setD, error, retry, trouble, waiting: trouble ?? <Loading /> }
}
