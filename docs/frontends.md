# Frontends

A module can ship its own UI: a small React ES module (a "remote") embedded
in the binary. A shell composes every module's remote into one single-page
app from a per-subject manifest, so no product keeps a list of pages by hand.

## 1. Declare the UI

```rust
static USER_UI: omale::Dir = omale::include_dir!("$OUT_DIR/ui/user");
static OPERATOR_UI: omale::Dir = omale::include_dir!("$OUT_DIR/ui/operator");

// inside `impl Module for Tasks`
fn frontend(&self) -> Option<Frontend> {
    Some(Frontend {
        user: Some(UiSurface {
            assets: &USER_UI,
            entry: "src/user.tsx",
            nav: &[NavEntry { label: "Tasks", path: "/ui/tasks" }],
        }),
        operator: Some(UiSurface {
            assets: &OPERATOR_UI,
            entry: "src/operator.tsx",
            nav: &[NavEntry { label: "All tasks", path: "/ui/all-tasks" }],
        }),
        shared: omale_shell::SHARED,
    })
}
```

The host serves the files under `/<module-id>/_ui/`. The `user` surface is on
the app listener. The `operator` surface is only on the
[operator](concepts.md#operator) listener. `shared` pins the React version: the
shell loads one React for every remote.

## 2. Build it with cargo

```rust
// build.rs (build-dependency: omale-ui-build)
fn main() {
    omale_ui_build::build_surfaces("ui", &["user", "operator"]);
}
```

`build.rs` runs `pnpm install --frozen-lockfile` at the pnpm workspace root when
needed, then the build into `OUT_DIR`. It reruns when sources change. Node and
pnpm are build requirements, and no build output is committed.

In `ui/`, `vite.config.ts` uses
`omaleRemote({ module: "tasks", entries: { user: "src/user.tsx", operator: "src/operator.tsx" }, port: 5180 })`
from `@omale/shell-kit/vite-remote`. The package's `build` script runs
`omale-remote-build user operator`.

## 3. Write a remote

```tsx
// ui/src/user.tsx
import { defineRemote, useShellEvent, type RemoteProps } from "@omale/shell-kit/remote";

export default defineRemote({
  routes: { "/ui/tasks": TasksPage },
  widgets: { "open-count": OpenCount },
});

function TasksPage({ shell }: RemoteProps) {
  // GET /tasks/orgs/<current org>/tasks: the module mount, the org, the path
  const load = () => shell.json<Task[]>("/tasks", { org: true });
  useShellEvent("org-changed", () => void load());
  // /ui/tasks/42 renders this page too, with shell.rest === "/42"
  ...
}
```

A route key owns its path and everything below; `:name` segments land in
`shell.params`, the deepest and most literal key wins. Each page renders in
an error boundary. `shell` (also `useShell()`) carries `me`, `org`/`setOrg`,
`locale`, `theme`, `listener`, `navigate`, `fetch`/`json` (the module's own
API, a non-2xx throws `ShellHttpError`), the `events` bus and `wired(subject)`
([optional wiring](events.md#optional-wiring)). Emit `entitlement-changed`
after a checkout or trial so the shell refetches the manifest.

## Navigation and widgets

`Module::nav` enriches a `NavEntry` with an icon (lucide names), translated
labels, a default section, a badge (a cheap module `GET` answering
`omale::NavBadge`, polled) and child pages: `Nav::user("/ui/tasks")
.icon("list-checks").label("fr", "Tâches").child(Nav::page(...))`. A `Nav`
whose path is not a declared `NavEntry` fails the boot. `Nav::requires`
locks an entry, display only: put the same requirement on the routes
([Gating](gating.md#nav-widgets-schedules-and-wiring)).

A widget is a component a remote exports for other pages to embed, declared
host-side with `Widget::user("open-count")` and embedded anywhere with
`<RemoteWidget module="tasks" name="open-count" />`. It still talks only to
its own module. `whenLocked` and `absent` choose what renders when it is
locked or its module is not composed.

`GET /manifest.json` (`?org=<id>` for one org's gates) lists per module its
mount, entry, nav entries and widgets as `enabled` or `locked`, and which
optional events are `wired`. Locked entries show disabled and their remote is
not loaded; unwired ones are left out.

## The shell

Add `.module(omale_shell::Shell)` to the host, with the SPA built in:
`omale-shell = { ..., features = ["ui"] }` (needs Node 22 and pnpm at build
time). Without the feature the host refuses to boot with the shell composed;
`Bundle`, `ShellConfig` and the shared React constants stay available, for a
product shell of its own. Likewise `omale-debug` serves its console page only
with `features = ["ui"]`; its JSON API under `/_debug/api/` needs no Node.

The shell serves the SPA at `/` and `/ui/*`
on both listeners, renders the nav, an org switcher and a theme
toggle, and loads the active page's remote. In development,
`[shell] remote_overrides.tasks = "http://127.0.0.1:5180/src/user.tsx"` loads
one remote's user entry from its Vite dev server (`pnpm run dev` in its
`ui/`). Overrides are per surface, and each listener reads only its own: a
bare string is the user surface alone; `remote_overrides.tasks.user` and
`remote_overrides.tasks.operator` set each one (env
`OMALE_CFG_SHELL__REMOTE_OVERRIDES__TASKS__OPERATOR`), the operator one
pointing at the same server's `src/operator.tsx`.

A product wanting its own chrome writes a module serving its own SPA with
`omale_shell::Bundle::new(&UI, "/_web/")` (`router(config, Listener::App)`
and `Listener::Operator`, `check("web")` in `start`), built with
`omaleShell({ base: "/_web/" })` from `@omale/shell-kit/vite`; the two bases
must match. The kit's runtime (`fetchManifest`, `navItems`, `navTree`,
`RemotePage`, `RemoteWidget`, `useShellBase`) does the rest.
[`crates/omale-shell/ui`](../crates/omale-shell/ui) is a complete shell on
the kit and the simplest starting point.

Remotes style against shadcn's CSS custom properties (HSL triplets used as
`hsl(var(--primary))`), so they follow the shell's theme. A shell defines all
of them for light and dark: `--background` and `--foreground`; `--card`,
`--popover`, `--primary`, `--secondary`, `--muted`, `--accent` and
`--destructive`, each with a `-foreground` pair; `--border`, `--input`,
`--ring`; and `--radius` (a length). Reference:
[`crates/omale-shell/ui/src/styles.css`](../crates/omale-shell/ui/src/styles.css).
