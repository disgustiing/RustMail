import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vite";

// Tauri ждёт фиксированный порт и не должен перезапускать окно
// при изменениях в Rust-части.
export default defineConfig({
  plugins: [svelte()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/crates/**", "**/src-tauri/**", "**/target/**", "**/docs/**"],
    },
  },
  build: {
    target: "chrome110",
    emptyOutDir: true,
  },
});
