import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import wails from "@wailsio/runtime/plugins/vite";
import path from "node:path";
import type { Plugin } from "vite";

// The generated bindings call Go through Core.Call (src/lib/core-runtime.ts),
// except Core's own binding, which needs the real runtime.
const coreRuntime = path.resolve(__dirname, "./src/lib/core-runtime.ts");
function viaCore(): Plugin {
  return {
    name: "relay-via-core",
    enforce: "pre",
    resolveId(source, importer) {
      if (source !== "@wailsio/runtime" || !importer) return null;
      const from = importer.split(path.sep).join("/");
      if (!from.includes("/frontend/bindings/") || from.endsWith("/coreservice.ts")) return null;
      return coreRuntime;
    },
  };
}

// https://vitejs.dev/config/
export default defineConfig({
  server: {
    host: "127.0.0.1",
    port: Number(process.env.WAILS_VITE_PORT) || 9245,
    strictPort: true,
  },
  resolve: {
    alias: { "@": path.resolve(__dirname, "./src") },
  },
  plugins: [viaCore(), react(), tailwindcss(), wails("./bindings")],
});
