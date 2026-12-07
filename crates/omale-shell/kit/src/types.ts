import type { ComponentType } from "react";
import type { BootContext } from "./instrument";

/** `window.__OMALE_SHELL__`, injected by the server into index.html. */
export interface ShellConfig {
  title: string;
  /** Module id → entry URL replacing the manifest entry (dev hot reload),
   *  already resolved by the server to this listener's surface. */
  remoteOverrides: Record<string, string>;
  listener: "app" | "operator";
  /** Rust `BundleOptions::product`; absent unless the product sets one. */
  product?: unknown;
}

/** `GET /manifest.json`, which differs per listener and per subject. */
export interface Manifest {
  shared: Record<string, string>;
  modules: ManifestModule[];
}

export interface ManifestModule {
  id: string;
  mount: string;
  ui: ManifestUi | null;
  /** Subject the module reads → whether a producer is wired in this
   *  composition. Read it through `isWired` / `shell.wired(subject)`. */
  wired?: Record<string, boolean>;
}

export interface ManifestUi {
  entry: string;
  nav: ManifestNav[];
  state: "enabled" | "locked";
  /** From `Module::widgets`. */
  widgets?: ManifestWidget[];
  /** The remote exports `boot(ctx)`, run at shell startup (`Module::boot_surfaces`). */
  boot?: boolean;
}

/** `state` is `locked` when the module is, or when the caller fails the
 *  widget's own `Widget::requires`, the same rule as a nav entry. */
export interface ManifestWidget {
  name: string;
  feature: string | null;
  state: "enabled" | "locked";
}

/** `feature`/`state` come from `Module::nav_requires`: an entry can be
 *  `locked` inside an enabled module; without them the module's state
 *  decides. The optional metadata comes from `Module::nav`. */
export interface ManifestNav {
  /** Fallback when `labels` has no match for the locale. */
  label: string;
  path: string;
  feature?: string | null;
  state?: "enabled" | "locked";
  /** Keyed by lowercase language tag. */
  labels?: Record<string, string>;
  /** Lucide spelling; shells fall back to a generic icon. */
  icon?: string;
  /** Default section id; the product layout may override it. */
  section?: string;
  /** Absolute URL answering a `NavBadge`. */
  badge?: string;
  /** One level deep; each child is its own nav entry. */
  children?: ManifestNav[];
}

/** Mirrors `omale::NavBadge`. */
export interface NavBadge {
  count: number | null;
  tone: "neutral" | "info" | "warning" | "danger";
}

/** A remote's default export: this object, or a single component owning
 *  every nav path of its module (normalized to `{ routes: {}, page }`).
 *
 *  Each `routes` key owns itself and everything below it; `:name` segments
 *  capture (see `matchRoute`). */
export interface Remote {
  routes: Record<string, ComponentType<RemoteProps>>;
  /** Keyed by the names declared in `Module::widgets`. A widget-only remote
   *  may omit `routes`. */
  // eslint-disable-next-line @typescript-eslint/no-explicit-any -- each widget declares its own props; RemoteWidget passes the caller's through unchecked
  widgets?: Record<string, ComponentType<WidgetProps<any>>>;
  /** Catch-all page. */
  page?: ComponentType<RemoteProps>;
  /** Called once at shell startup when the module declares
   *  `Module::boot_surfaces`, for instrumentation that runs on every page.
   *  A boot-only remote may omit `routes`. */
  boot?: (ctx: BootContext) => void | Promise<void>;
}

/** `entry` has `remoteOverrides` applied. */
export interface WidgetItem {
  moduleId: string;
  mount: string;
  name: string;
  entry: string;
  feature: string | null;
  locked: boolean;
}

/** One nav entry, flattened across modules. */
export interface NavItem {
  moduleId: string;
  mount: string;
  label: string;
  path: string;
  entry: string;
  locked: boolean;
  labels?: Record<string, string>;
  icon?: string;
  section?: string;
  badge?: string;
  /** Set on a child page: its parent entry's path. */
  parent?: string;
}

declare global {
  interface Window {
    __OMALE_SHELL__?: ShellConfig;
  }
}

/** `GET /_omale/me`. */
export interface Me {
  subject: string;
  /** After the host's operator policy is applied. */
  operator: boolean;
  /** Sorted by org id. */
  orgs: MeOrg[];
}

export interface MeOrg {
  org: string;
  role: string | null;
}

export type EventHandler = (detail: unknown) => void;

/** In-page pub/sub between remotes (e.g. `"org-changed"`), how they tell each
 *  other to invalidate without importing each other. */
export interface EventBus {
  emit(topic: string, detail?: unknown): void;
  /** Returns the unsubscribe function. */
  on(topic: string, handler: EventHandler): () => void;
}

export interface ShellFetchInit extends RequestInit {
  /** Prefix `/orgs/<org>` after the module mount: `true` = the current org
   *  (throws when there is none), a string = that org. */
  org?: boolean | string;
  /** Use `path` verbatim (no module mount prefix). */
  absolute?: boolean;
  /** JSON-encode as the body and set `content-type: application/json`. */
  jsonBody?: unknown;
}

/** The page-wide part of every remote's context, built once by the shell
 *  (`useShellBase` or by hand) and passed to `RemotePage`. */
export interface ShellBase {
  /** `null` while loading or when the caller is not authenticated. */
  me: Me | null;
  /** `null` when the caller has none. */
  org: string | null;
  /** `useShellBase` persists it and emits `"org-changed"` on `events`. */
  setOrg(org: string | null): void;
  /** BCP 47, e.g. `"fr-FR"`. */
  locale: string;
  /** e.g. `"light"` / `"dark"`. */
  theme: string;
  listener: "app" | "operator";
  /** Takes an absolute path. */
  navigate(path: string, opts?: { replace?: boolean }): void;
  /** Called on any 401 seen by `ShellContext.fetch`. */
  onUnauthorized(): void;
  events: EventBus;
  /** What `RemoteWidget` resolves widgets against, also from inside a
   *  remote page; absent when the shell does not provide it. */
  manifest?: Manifest | null;
}

/** A remote page's `shell` prop, also available through `useShell()`. */
export interface ShellContext extends Omit<ShellBase, "navigate"> {
  moduleId: string;
  /** `"/<module-id>"`, or `"/"` when mounted at root. */
  mount: string;
  /** Full current pathname, e.g. `"/ui/plans/42/edit"`. */
  path: string;
  /** The routes key (or nav path) this page owns, e.g. `"/ui/plans"`. */
  basePath: string;
  /** What `basePath` did not consume: `""` or `"/42/edit"`. */
  rest: string;
  /** Named `:param` segments of the matched routes key. */
  params: Record<string, string>;
  /** Absolute paths pass through; relative ones resolve under `basePath`. */
  navigate(path: string, opts?: { replace?: boolean }): void;
  /** `fetch` against the module mount (`/<module>[/orgs/<org>]<path>`),
   *  same-origin credentials, 401 → the shell's `onUnauthorized`. */
  fetch(path: string, init?: ShellFetchInit): Promise<Response>;
  /** `fetch` + parsed JSON; a non-2xx status throws `ShellHttpError`. */
  json<T = unknown>(path: string, init?: ShellFetchInit): Promise<T>;
  /** Whether a producer of `subject` is wired in this composition. `false`
   *  when the manifest does not list it. */
  wired(subject: string): boolean;
}

export interface RemoteProps {
  shell: ShellContext;
}

/** The embedding page's props plus a shell context bound to the widget's
 *  own module: `fetch` hits that module's API. `locked` is only ever
 *  `true` when the page asked `RemoteWidget` to render locked widgets. */
export type WidgetProps<P = Record<string, never>> = P & {
  shell: ShellContext;
  locked: boolean;
};
