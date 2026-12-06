import path from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
    },
  },
  clearScreen: false,
  build: {
    // Full hls.js (~599 kB minified / ~187 kB gzip) is isolated into a lazy chunk loaded only for .m3u8 streams; all eager/app chunks are <= 145 kB.
    chunkSizeWarningLimit: 650,
    rollupOptions: {
      output: {
        manualChunks(id) {
          const norm = id.replace(/\\/g, "/");
          if (
            norm.includes("/node_modules/react/") ||
            norm.includes("/node_modules/react-dom/") ||
            norm.includes("/node_modules/scheduler/")
          ) {
            return "react-vendor";
          }
          if (norm.includes("/node_modules/@radix-ui/")) {
            return "radix-ui";
          }
          if (norm.includes("/node_modules/lucide-react/")) {
            return "lucide";
          }
          if (norm.includes("/node_modules/hls.js/")) {
            return "hls";
          }
          return undefined;
        },
      },
    },
  },
  server: {
    port: 1420,
    strictPort: true,
  },
});
