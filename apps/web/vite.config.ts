import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";

const webRoot = fileURLToPath(new URL(".", import.meta.url));

export default defineConfig({
  root: webRoot,
  plugins: [react()],
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}"],
  },
  server: {
    port: 9003,
    proxy: {
      // The Rust auth runtime (ma-auth) owns /api/auth. Keep it before the
      // legacy /api fallback, Vite matches proxy keys in order.
      "/api/auth": "http://127.0.0.1:9013",
      // Phase 10: same-origin /api during development → no CORS surface.
      "/api": "http://localhost:4310",
    },
  },
  build: {
    rollupOptions: {
      output: {
        manualChunks: {
          three: ["three"],
          "react-vendor": ["react", "react-dom"],
        },
      },
    },
  },
});
