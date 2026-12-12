import { fileURLToPath } from "node:url";
import { resolve } from "node:path";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";
import { noDebugOutput } from "./build/no-debug-output.mjs";
import { rfProBoundary, rfProGuard } from "./build/rf-pro-boundary.mjs";

const uiRoot = fileURLToPath(new URL(".", import.meta.url));
const checkoutRoot = resolve(uiRoot, "../../..");

export default defineConfig(({ mode }) => {
  // Default builds and vitest always use the public stub; only mode "licensed" reads the private root.
  const boundary = rfProBoundary({ checkoutRoot, uiRoot, licensed: mode === "licensed" });
  return {
    base: "./",
    plugins: [react(), tailwindcss(), rfProGuard(boundary, checkoutRoot), noDebugOutput()],
    resolve: {
      alias: {
        "@rf/pro": boundary.entry,
        "@": resolve(uiRoot, "src"),
      },
    },
    build: {
      outDir: "dist",
      emptyOutDir: true,
      sourcemap: false,
      assetsInlineLimit: 0,
      modulePreload: { polyfill: false },
      target: "safari17",
    },
    server: { host: "127.0.0.1", strictPort: true },
    test: {
      environment: "jsdom",
      include: ["src/**/*.test.{ts,tsx}"],
      setupFiles: ["src/test/setup.ts"],
      restoreMocks: true,
    },
  };
});
