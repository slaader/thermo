import { defineConfig } from "vite";
import { resolve } from "node:path";

// Three pages, one per window: main dashboard, tray flyout, settings. No framework.
export default defineConfig({
  root: resolve(__dirname, "ui"),
  clearScreen: false,
  server: { port: 5173, strictPort: true },
  build: {
    outDir: resolve(__dirname, "dist"),
    emptyOutDir: true,
    target: "es2023",
    rollupOptions: {
      input: {
        main: resolve(__dirname, "ui/index.html"),
        flyout: resolve(__dirname, "ui/flyout.html"),
        settings: resolve(__dirname, "ui/settings.html"),
      },
    },
  },
});
