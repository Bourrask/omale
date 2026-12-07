# Frontends

This page shows how a module ships its own UI. You need it when a module has
pages or widgets for users or operators.

Each module's UI is a small React ES module, a "remote", embedded in the binary.
A shell builds one single-page app from all remotes. A manifest tells it what
the current [subject](concepts.md#subject) (the caller) may see; no product
keeps a list of pages by hand.

```
browser -> shell SPA (/ui/*)
             | GET /manifest.json   modules, nav, enabled/locked
             | import /tasks/_ui/...  one remote per module
             v
           remote page -> its own module's API only
```

The reference is [`examples/basic`](../examples/basic) with cargo feature `ui`
(`just run-example-ui`). Its `tasks` module declares the UI in `src/ui.rs`,
builds it in `build.rs`, and keeps the remote in `ui/` with one entry per
surface, `src/user.tsx` and `src/operator.tsx`.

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

A route key owns its path and everything below it. `shell` (also `useShell()`)
gives the page the current user and org, locale, theme, navigation, and
`fetch`/`json` for its own module's API.

## 4. Compose the shell

Add `.module(omale_shell::Shell)` to the host and build `omale-shell` with
`features = ["ui"]` (Node 22 and pnpm at build time). The shell serves the SPA
at `/` and `/ui/*` on both listeners. It draws the nav, an org switcher and a
theme toggle, and loads the active page's remote.

## What can go wrong

| Symptom                                       | Cause and fix                                                                                                         |
| --------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| Boot fails: two modules disagree on React     | Every remote must use `omale_shell::SHARED`. Align the versions.                                                      |
| Boot fails: a surface's entry is not embedded | The UI was not built. Enable the `ui` feature, or return `None` from `frontend`.                                      |
| Boot fails with the shell composed            | `omale-shell` was built without `features = ["ui"]`.                                                                  |
| A remote loads a second React                 | It bundled React. `omaleRemote` keeps it a bare import; don't override that.                                          |
| A locked page still returns data              | `Nav::requires` is display only. Gate the routes too ([Gating](gating-in-depth.md#nav-widgets-schedules-and-wiring)). |
| A new grant does not show                     | The shell refetches the manifest on `entitlement-changed`, on window focus, or on reload.                             |

## Details

**Serving.** Remote files live under `/<module-id>/_ui/` even for a
`mount_at_root` module. `entry` is the source path, which the host resolves
through Vite's manifest. Client paths live under `/ui/`; a reload never lands
on an API mount.

**Optional UI build.** To keep Node and pnpm out of builds that serve no UI (a
backend-only CI job, a headless tool), declare `[features] ui = []` and wrap the
`build.rs` call in `omale_ui_build::build_if_feature("ui", || ...)`. Without the
feature `$OUT_DIR/ui` stays empty and `include_dir!` still compiles.
`Module::frontend` should then return `None` (`cfg!(feature = "ui")`). Likewise
`omale-debug` serves its console page only with `features = ["ui"]`. Its JSON
API under `/_debug/api/` needs no Node.

**Routes and the shell object.** `:name` route segments land in `shell.params`.
The deepest and most literal key wins. Each page renders in an error boundary.
`shell` carries `me`, `org`/`setOrg`, `locale`, `theme`, `listener`, `navigate`,
`fetch`/`json` (a non-2xx throws `ShellHttpError`), the `events` bus and
`wired(subject)` ([optional wiring](events.md#optional-wiring)). Emit
`entitlement-changed` after a checkout or trial so the shell refetches the
manifest.

**Navigation.** `Module::nav` adds to a `NavEntry` an icon (lucide names),
translated labels, a default section, a badge and child pages:
`Nav::user("/ui/tasks").icon("list-checks").label("fr", "Tâches").child(Nav::page(...))`.
A `Nav` whose path is not a declared `NavEntry` fails the boot. A badge is a
cheap module `GET` answering `omale::NavBadge`, polled. The default shell draws
a curated set of icons and a generic one for other names.

**Widgets.** A widget is a component a remote exports for other pages to embed.
Declare it host-side with `Widget::user("open-count")` and embed it with
`<RemoteWidget module="tasks" name="open-count" />`. It still talks only to its
own module. `whenLocked` and `absent` choose what renders when it is locked or
its module is not composed.

**The manifest.** `GET /manifest.json` (`?org=<id>` for one org's gates) lists
per module its mount, entry, nav entries and widgets. Each entry is `enabled`,
or `locked` when the [feature gate](concepts.md#feature-gate) refuses it. The
manifest also says which [optional events](events.md#optional-wiring) are
`wired`. Locked entries show disabled and their remote is not loaded. Unwired
ones are left out.

**Dev server overrides.**
`[shell] remote_overrides.tasks = "http://127.0.0.1:5180/src/user.tsx"` loads
the user entry from the remote's Vite dev server (`pnpm run dev` in its `ui/`).
A bare string sets the user surface. `remote_overrides.tasks.user` and
`remote_overrides.tasks.operator` set each one, and each listener reads only its
own. In env: `OMALE_CFG_SHELL__REMOTE_OVERRIDES__TASKS__OPERATOR`
([configuration](deploying.md#configuration)).

**A product's own shell.** Write a module serving its own SPA with
`omale_shell::Bundle::new(&UI, "/_web/")` (`router(config, Listener::App)` and
`Listener::Operator`, `check("web")` in `start`). Build it with
`omaleShell({ base: "/_web/" })` from `@omale/shell-kit/vite`. The two bases
must match. With `icon: "favicon.svg"` (a file of the Vite public dir), `Bundle`
also answers `/favicon.ico`. From the kit's runtime, `fetchManifest` loads
`/manifest.json`, `navItems` and `navTree` turn it into nav entries and
sections, `RemotePage` and `RemoteWidget` load and mount remotes, and
`useShellBase` builds the `shell` object remotes receive. Without
the `ui` feature, `Bundle`, `ShellConfig` and the shared React constants stay
available. [`crates/omale-shell/ui`](../crates/omale-shell/ui) is a complete
shell on the kit to start from.

**Theme tokens.** Remotes style against shadcn's CSS custom properties
(`hsl(var(--primary))`) and follow the shell's theme. A shell of your own
defines all of them for light and dark, as
[`crates/omale-shell/ui/src/styles.css`](../crates/omale-shell/ui/src/styles.css)
does.

**Using the kit from another repo.** `@omale/shell-kit` is not on npm. A product
repo compiles it from the omale checkout cargo already fetched: the UI builds
against the kit of the omale version the Rust side links.

- Depend on `omale-ui-build` (a build-dependency of each UI crate) from the same
  omale source as `omale`.
- In the root `package.json`, name the upstream and a crate of it in the cargo
  graph: `"uiUpstreams": { "omale": "omale-ui-build" }`.
- Copy `crates/omale-ui-build/pnpmfile.cjs` to the repo root as `.pnpmfile.cjs`.
  The same text is `omale_ui_build::PNPMFILE`. Compare the two in a test to keep
  the copy current. The cargo and pnpm workspace roots must be the same
  directory.
- Depend on the kit through `.deps`, relative to the UI package:
  `"@omale/shell-kit": "link:../../../.deps/omale/crates/omale-shell/kit"`. Add
  `/.deps` to `.gitignore`.
- In `pnpm-workspace.yaml`, set `nodeLinker: hoisted` and
  `autoInstallPeers: false`. Declare the kit's peers (`react`, `react-dom`,
  `vite`) in the UI package. Set `"preserveSymlinks": true` in its
  `tsconfig.json`, since the kit's imports resolve from the consumer.

`.pnpmfile.cjs` points `.deps/<name>` at the checkout `cargo metadata` resolves
(a git checkout, or a `[patch]` path) before every install, and the link follows
a version bump. A pnpm-only step therefore needs `cargo` on `PATH`, unless the
links already exist.
