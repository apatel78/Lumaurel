// A confirmation popup that matches the app (light or dark), in place of the browser's
// own window.confirm(). Used by the React app and, through shell.tsx, the server pages.
import { closeOnBack } from "./back"

/** With `alt`, a third button between the two answers "alt". */
export function confirmDialog(message: string, opts: { confirm?: string; danger?: boolean; alt?: string } = {}): Promise<boolean | "alt"> {
  return new Promise((resolve) => {
    const d = document.createElement("dialog")
    d.className = "confirm-dialog"
    const p = document.createElement("p")
    p.textContent = message
    p.style.whiteSpace = "pre-line"
    p.id = "confirm-text"
    d.setAttribute("role", "alertdialog")
    d.setAttribute("aria-labelledby", p.id)
    const row = document.createElement("div")
    row.className = "confirm-actions"
    const cancel = document.createElement("button")
    cancel.type = "button"
    cancel.className = "confirm-cancel"
    cancel.textContent = "Cancel"
    const ok = document.createElement("button")
    ok.type = "button"
    ok.className = opts.danger === false ? "confirm-ok" : "confirm-ok danger"
    ok.textContent = opts.confirm ?? "OK"
    row.append(cancel)
    let answer: boolean | "alt" = false
    if (opts.alt) {
      const alt = document.createElement("button")
      alt.type = "button"
      alt.className = "confirm-cancel"
      alt.textContent = opts.alt
      alt.onclick = () => close("alt")
      row.append(alt)
    }
    row.append(ok)
    d.append(p, row)
    const close = (yes: boolean | "alt") => {
      answer = yes
      d.close()
    }
    cancel.onclick = () => close(false)
    ok.onclick = () => close(true)
    // A click on the dimmed backdrop (outside the box) cancels.
    d.addEventListener("click", (e) => {
      if (e.target === d) close(false)
    })
    const closed = closeOnBack(() => close(false))
    d.addEventListener("close", () => {
      closed()
      d.remove()
      resolve(answer)
    })
    // The popup itself takes focus, so neither button starts out highlighted; Tab reaches them, Esc cancels.
    d.autofocus = true
    d.tabIndex = -1
    document.body.append(d)
    d.showModal()
  })
}
