import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [svelte()],
  clearScreen: false,
  // MapLibre starts its worker as a module.
  worker: { format: "es" },
  server: { port: 5173, strictPort: true },
  build: { target: "safari15", chunkSizeWarningLimit: 1500 },
});
