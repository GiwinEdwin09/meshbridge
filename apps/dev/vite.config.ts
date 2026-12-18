import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Node's `process`, declared here so the frontends don't need @types/node.
declare const process: { env: Record<string, string | undefined> };

// Tauri expects a fixed port and its own env prefix. WebView2 on Windows is Chromium; macOS and
// Linux use WebKit, so the build targets Safari 15 there.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1430, strictPort: true, host: "127.0.0.1" },
  envPrefix: ["VITE_", "TAURI_ENV_"],
  build: {
    target: process.env.TAURI_ENV_PLATFORM === "windows" ? "chrome105" : "safari15",
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
    // three.js is most of this; the app loads it from disk, so one chunk is fine.
    chunkSizeWarningLimit: 1500,
  },
});
