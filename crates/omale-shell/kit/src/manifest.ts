import { ShellHttpError } from "./fetch";
import type { Manifest, ManifestNav, NavItem, ShellConfig, WidgetItem } from "./types";

/** Root-relative, not relative: from /ui/x a relative "manifest.json" would
 *  hit the /ui/* HTML fallback. A non-2xx status throws a `ShellHttpError`
 *  carrying the server's `error`. */
export async function fetchManifestIn(org: string | null, f: typeof fetch = fetch): Promise<Manifest> {
  const url = org ? `/manifest.json?org=${encodeURIComponent(org)}` : "/manifest.json";
  const res = await f(url, { credentials: "same-origin" });
  if (!res.ok) {
    let message = `manifest.json: HTTP ${res.status}`;
    let body: unknown = undefined;
    try {
      body = await res.json();
      if (typeof body === "object" && body !== null && "error" in body) {
        message = String((body as { error: unknown }).error);
      }
    } catch {
      /* not JSON: keep the status message */
    }
    throw new ShellHttpError(res.status, message, body);
  }
  return (await res.json()) as Manifest;
}

export async function fetchManifest(): Promise<Manifest> {
  return fetchManifestFor(null);
}

/** Entitlement states evaluated in `org`'s context (the caller must be a
 *  member), so pass the current org for org-granted modules to show as
 *  enabled. Separate from `fetchManifest`, which is used directly as a query
 *  function whose first argument is not an org. Use `isStaleOrg` to tell a
 *  revoked membership from other failures. */
export async function fetchManifestFor(org: string | null): Promise<Manifest> {
  return fetchManifestIn(org);
}

/** The membership was revoked since `/_omale/me` loaded: the shell should
 *  reload it and drop the stored org. */
export function isStaleOrg(err: unknown, org: string | null): boolean {
  return org !== null && err instanceof ShellHttpError && err.status === 403;
}

/** In manifest order, `remoteOverrides` applied. An entry is locked when its
 *  module or parent is, or when the host locked the entry itself
 *  (`Module::nav_requires`). */
export function navItems(manifest: Manifest, config: ShellConfig): NavItem[] {
  return manifest.modules.flatMap((m) => {
    const ui = m.ui;
    if (!ui) return [];
    const entry = config.remoteOverrides[m.id] ?? ui.entry;
    const item = (n: ManifestNav, parent: NavItem | null): NavItem => ({
      moduleId: m.id,
      mount: m.mount,
      label: n.label,
      path: n.path,
      entry,
      locked: ui.state === "locked" || (parent?.locked ?? false) || n.state === "locked",
      ...(n.labels ? { labels: n.labels } : {}),
      ...(n.icon ? { icon: n.icon } : {}),
      ...(n.section ? { section: n.section } : {}),
      ...(n.badge ? { badge: n.badge } : {}),
      ...(parent ? { parent: parent.path } : {}),
    });
    return ui.nav.flatMap((n) => {
      const top = item(n, null);
      return [top, ...(n.children ?? []).map((c) => item(c, top))];
    });
  });
}

/** In manifest order, `remoteOverrides` applied. */
export function widgetItems(manifest: Manifest, config: Pick<ShellConfig, "remoteOverrides">): WidgetItem[] {
  return manifest.modules.flatMap((m) => {
    const ui = m.ui;
    if (!ui) return [];
    return (ui.widgets ?? []).map((w) => ({
      moduleId: m.id,
      mount: m.mount,
      name: w.name,
      entry: config.remoteOverrides[m.id] ?? ui.entry,
      feature: w.feature ?? null,
      locked: ui.state === "locked" || w.state === "locked",
    }));
  });
}

/** Whether `subject`, spelled as the module's contract declares it, has a
 *  producer in this composition; a UI can hide what depends on it.
 *  `false` whenever the manifest does not list it. */
export function isWired(manifest: Manifest | null | undefined, moduleId: string, subject: string): boolean {
  return manifest?.modules.find((m) => m.id === moduleId)?.wired?.[subject] === true;
}

/** `undefined` when the module is not composed or lists no such widget, and
 *  a composite page simply leaves it out. */
export function findWidget(
  manifest: Manifest,
  config: Pick<ShellConfig, "remoteOverrides">,
  moduleId: string,
  name: string,
): WidgetItem | undefined {
  return widgetItems(manifest, config).find((w) => w.moduleId === moduleId && w.name === name);
}

/** Exact or deepest prefix match. */
export function matchPath<T extends { path: string }>(items: T[], path: string): T | undefined {
  let best: T | undefined;
  for (const item of items) {
    const hit = path === item.path || path.startsWith(item.path.replace(/\/$/, "") + "/");
    if (hit && (!best || item.path.length > best.path.length)) best = item;
  }
  return best;
}
