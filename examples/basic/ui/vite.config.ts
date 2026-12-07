import { defineConfig } from "vite";
import { omaleRemote } from "@omale/shell-kit/vite-remote";

// One build per surface, served under /tasks/_ui/ on its own listener. The
// entries must equal `UiSurface.entry` in ../src/ui.rs. `pnpm run dev` serves
// them on :5180 for the shell's remote overrides.
export default defineConfig({
  plugins: [
    ...omaleRemote({
      module: "tasks",
      entries: { user: "src/user.tsx", operator: "src/operator.tsx" },
      port: 5180,
    }),
  ],
});
