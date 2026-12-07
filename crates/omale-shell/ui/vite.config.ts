import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { omaleShell } from "@omale/shell-kit/vite";

// `base` must match `ASSET_PREFIX` in src/lib.rs.
export default defineConfig({
  plugins: [omaleShell({ base: "/_shell/", icon: "favicon.svg" }), react()],
});
