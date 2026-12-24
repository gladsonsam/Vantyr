import path from "node:path";
import { defineConfig, loadEnv } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { precompress } from "./vite.compress";

// `VANTYR_API_TARGET` points the dev proxy at another server, e.g. the live one with
// `npm run dev:live` (see .env.live). Defaults to a local server on port 9000.
export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, process.cwd(), "");
  const apiTarget = env.VANTYR_API_TARGET || "http://localhost:9000";

  const network = {
    allowedHosts:
      env.VANTYR_DEV_ALLOWED_HOSTS?.split(",")
        .map((host) => host.trim())
        .filter(Boolean) ?? [],
    proxy: {
      // The server refuses plain HTTP unless it sees a TLS-terminating proxy.
      "/api": {
        target: apiTarget,
        changeOrigin: true,
        headers: { "x-forwarded-proto": "https" },
      },
      "/ws": {
        target: apiTarget.replace(/^http/, "ws"),
        ws: true,
        changeOrigin: true,
        // The server only accepts sockets opened from its own address.
        rewriteWsOrigin: true,
        headers: { "x-forwarded-proto": "https" },
      },
    },
  };

  return {
    // Live mode rebuilds on every save, and `vite preview` compresses by itself.
    plugins: [react(), tailwindcss(), mode === "live" ? null : precompress()],
    resolve: {
      alias: {
        "@": path.resolve(import.meta.dirname, "./src"),
      },
    },
    build: {
      rollupOptions: {
        output: {
          manualChunks(id) {
            if (id.includes("node_modules/react-dom") || id.includes("node_modules/react/")) {
              return "react-vendor";
            }
            if (id.includes("node_modules/lucide-react")) {
              return "lucide";
            }
            // The terminal emulator is only needed once the Terminal tab mounts,
            // and it is by far the heaviest dependency.
            if (id.includes("node_modules/@xterm/")) {
              return "xterm";
            }
            if (id.includes("node_modules/react-router")) {
              return "router";
            }
          },
        },
      },
    },
    // Both servers pass API and WS requests on to the Rust server, so there are no CORS issues.
    server: network,
    preview: network,
  };
});
