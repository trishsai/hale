import { defineConfig } from "vite";

// "bridge" mode talks to crates/dev-bridge over HTTP, so the real engine can be driven from a
// browser in tests. The shipped app is always built without it.
export default defineConfig(({ mode }) => ({
  base: "./",
  define: { __BRIDGE__: JSON.stringify(mode === "bridge") },
  build: { target: ["safari16.4", "chrome111"], assetsInlineLimit: 0, modulePreload: false },
  server: { port: 5173, strictPort: true },
}));
