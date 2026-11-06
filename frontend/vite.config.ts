import { defineConfig } from "vite";

// Output is embedded into the Rust binary and served from courier-app://app/.
// No inline scripts or styles: the CSP forbids them.
export default defineConfig({
  base: "./",
  build: {
    target: "safari16",
    outDir: "dist",
    emptyOutDir: true,
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
    sourcemap: false,
  },
});
