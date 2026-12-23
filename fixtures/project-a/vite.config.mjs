import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { ainteractive } from "../../packages/vite-plugin/index.mjs";

export default defineConfig({
  plugins: [react(), ainteractive()],
  server: { host: "127.0.0.1", port: 4312, strictPort: true },
});
