import react from "@vitejs/plugin-react";
import { msw } from "msw/vite";
import { defineConfig } from "vitest/config";

// `vite` serves the UI against the fake API; `vite --mode proxy` against a `fournil ui` running
// at FOURNIL_UI_URL, 127.0.0.1:8080 by default.
export default defineConfig(({ mode }) => {
  const target = process.env.FOURNIL_UI_URL ?? "http://127.0.0.1:8080";
  const proxied = ["/api", "/auth", "/openapi.json", "/docs"];
  return {
    plugins: [react(), ...(mode === "proxy" ? [] : [msw()])],
    build: {
      // The server's Content-Security-Policy allows no `data:` URL.
      assetsInlineLimit: 0,
    },
    server: {
      proxy:
        mode === "proxy"
          ? Object.fromEntries(proxied.map((path) => [path, { target, changeOrigin: true }]))
          : {},
    },
    test: {
      environment: "jsdom",
      setupFiles: ["test/setup.ts"],
      // Well above the asyncUtilTimeout of test/setup.ts, so that an element that never appears
      // fails with Testing Library's message, after earlier slow waits of the same test too.
      testTimeout: 30_000,
      include: ["src/**/*.test.{ts,tsx}"],
      coverage: {
        provider: "v8",
        include: ["src/**"],
        exclude: ["src/api/generated/**", "src/fake/**", "src/**/*.test.{ts,tsx}"],
        reporter: ["text", ["text", { file: "summary.txt" }], "html"],
      },
    },
  };
});
