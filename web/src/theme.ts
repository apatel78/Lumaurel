// Light or dark, saved on this device. static/theme.js applies it before the page draws.
export type Theme = "light" | "dark"
const KEY = "lumaurel-theme"

export const getTheme = (): Theme => (document.documentElement.dataset.theme === "light" ? "light" : "dark")

export function setTheme(t: Theme) {
  try {
    if (t === "light") localStorage.setItem(KEY, "light")
    else localStorage.removeItem(KEY)
  } catch {
    // Not saved; still applies to this page.
  }
  if (t === "light") document.documentElement.dataset.theme = "light"
  else delete document.documentElement.dataset.theme
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", t === "light" ? "#f6f7f9" : "#0c0d0f")
}
