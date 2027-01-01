import fs from "node:fs";
import path from "node:path";
import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

const desktopRoot = fs.realpathSync.native(__dirname);

export default defineConfig({
  root: desktopRoot,
  plugins: [react()],
  resolve: {
    alias: {
      "@": path.resolve(desktopRoot, "./src"),
    },
  },
  test: {
    environment: "jsdom",
    setupFiles: ["./src/testSetup.ts"],
  },
});
