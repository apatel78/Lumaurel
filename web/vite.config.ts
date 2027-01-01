import { defineConfig } from "vitest/config"
import react from "@vitejs/plugin-react"

// The Rust server serves the build from static/app at /app/.
// `npm run dev` runs on :5173 and forwards API calls and old pages to the Rust server on :3000.
export default defineConfig({
  plugins: [react()],
  base: "/app/",
  test: { setupFiles: "src/test/setup.ts" },
  build: {
    outDir: "../static/app",
    emptyOutDir: true,
    rollupOptions: {
      // shell.js: the sidebar for the server-rendered settings pages (templates/layout.html).
      input: { main: "index.html", shell: "src/shell.tsx" },
      output: { entryFileNames: (c) => (c.name === "shell" ? "shell.js" : "assets/[name]-[hash].js") },
    },
  },
  server: {
    port: 5173,
    // The tests read static/theme.js, which sits next to web/.
    fs: { allow: [".."] },
    // Everything that isn't the React app goes to the Rust server (API, old pages, icons).
    proxy: {
      // Present requests as coming from the Rust server's own origin so its
      // cross-site check accepts POSTs made from the dev server.
      "^/(?!app/|@|src/|node_modules/).*": { target: "http://localhost:3000", headers: { origin: "http://localhost:3000" } },
    },
  },
})
