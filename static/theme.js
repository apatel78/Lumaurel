// Applies the saved light/dark choice before the page draws (no flash). Loaded in <head>.
// The toggle is in the sidebar (web/src/theme.ts).
try {
  if (localStorage.getItem("lumaurel-theme") === "light") {
    document.documentElement.dataset.theme = "light"
    document.querySelector('meta[name="theme-color"]')?.setAttribute("content", "#f6f7f9")
  }
} catch {}
