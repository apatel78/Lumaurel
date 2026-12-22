/**
 * Keeps your place when the thing you were on goes away: a deleted row, a button that was swapped for a form.
 * Browsers drop the focus to the top of the page then, so the next Tab would start all over.
 */
const CAN_FOCUS = "a[href], button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex='0']"
// Waits this long, so a form or panel that puts the focus somewhere itself goes first.
const SETTLE_MS = 80

const first = (box: Element) => [...box.querySelectorAll<HTMLElement>(CAN_FOCUS)].find((e) => e.tabIndex >= 0 && !!(e.offsetParent ?? e.getClientRects().length))

export function keepFocus(): () => void {
  // Where the focus was: everything around it, nearest first, and its place in each list.
  let was: { el: HTMLElement; around: { box: Element; index: number }[]; page: string } | null = null
  let timer = 0
  const page = () => location.hash.split("?")[0]
  const note = (e: FocusEvent) => {
    const el = e.target as HTMLElement
    const around: { box: Element; index: number }[] = []
    for (let child: Element = el; child.parentElement && child.parentElement.id !== "content" && child.parentElement !== document.body; child = child.parentElement) {
      around.push({ box: child.parentElement, index: [...child.parentElement.children].indexOf(child) })
    }
    was = { el, around, page: page() }
  }
  const restore = () => {
    if (!was || was.el.isConnected || was.page !== page()) return
    if (document.activeElement && document.activeElement !== document.body) return
    for (const { box, index } of was.around) {
      if (!box.isConnected) continue
      // The row that took its place, else the last one, else anything in the same card.
      const near = box.children[Math.min(index, box.children.length - 1)]
      const next = (near && (near.matches(CAN_FOCUS) ? (near as HTMLElement) : first(near))) ?? first(box)
      if (next) return next.focus({ preventScroll: true })
    }
  }
  const watch = new MutationObserver(() => {
    if (!was || was.el.isConnected) return
    clearTimeout(timer)
    timer = window.setTimeout(restore, SETTLE_MS)
  })
  document.addEventListener("focusin", note)
  watch.observe(document.body, { childList: true, subtree: true })
  return () => {
    clearTimeout(timer)
    document.removeEventListener("focusin", note)
    watch.disconnect()
  }
}
