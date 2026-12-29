import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";

const webRoot = fileURLToPath(new URL(".", import.meta.url));
// The standalone Rust runtime. An isolated test can point this elsewhere so it
// never shares a port or deployment with the owner's running instance.
const standalone = process.env.MEMORY_ATLAS_STANDALONE ?? "http://127.0.0.1:9013";
const rawPort = process.env.VITE_PORT ?? process.env.PORT;
const parsedPort = rawPort ? Number.parseInt(rawPort, 10) : Number.NaN;
const serverPort =
  Number.isInteger(parsedPort) && parsedPort > 0 && parsedPort <= 65535 ? parsedPort : 9003;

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
    host: "127.0.0.1",
    port: serverPort,
    proxy: {
      // The Rust auth runtime (ma-auth) owns /api/auth. Keep it before the
      // legacy /api fallback, Vite matches proxy keys in order.
      "/api/auth": standalone,
      // The standalone personal REST API (MVP-02B) on the same Rust runtime.
      "/api/v1": standalone,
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
