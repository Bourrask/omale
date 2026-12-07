import { useCallback, useEffect, useMemo, useState } from "react";
import { globalBus, ORG_CHANGED } from "./bus";
import { applyDocumentLang, shellConfig } from "./config";
import { emitIdentity, emitRoute, startBootRemotes } from "./instrument";
import { fetchMe, pickOrg } from "./org";
import { loadRemote } from "./remote";
import type { EventBus, Manifest, Me, ShellBase } from "./types";

export type MeState =
  | { status: "loading"; me: null }
  | { status: "ok"; me: Me | null }
  | { status: "error"; me: null; error: string };

/** `me` is `null` in the `ok` state when the caller is not authenticated. */
export function useMe(): MeState & { reload: () => void } {
  const [state, setState] = useState<MeState>({ status: "loading", me: null });
  const [tick, setTick] = useState(0);
  useEffect(() => {
    let live = true;
    fetchMe().then(
      (me) => live && setState({ status: "ok", me }),
      (e: unknown) => live && setState({ status: "error", me: null, error: String(e) }),
    );
    return () => {
      live = false;
    };
  }, [tick]);
  const reload = useCallback(() => setTick((t) => t + 1), []);
  return { ...state, reload };
}

function readStored(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function writeStored(key: string, value: string | null) {
  try {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    /* storage unavailable: the choice lasts for this page only */
  }
}

/** The stored choice while the caller still belongs to it, else their first
 *  org. `setOrg` emits `"org-changed"` only when the org actually changes. */
export function useCurrentOrg(
  me: Me | null,
  opts: { storageKey?: string; events?: EventBus } = {},
): [string | null, (org: string | null) => void] {
  const key = opts.storageKey ?? "omale.org";
  const events = opts.events ?? globalBus();
  const [chosen, setChosen] = useState<string | null>(() => readStored(key));
  const org = pickOrg(me, chosen);
  const setOrg = useCallback(
    (next: string | null) => {
      writeStored(key, next);
      setChosen(next);
      if (next !== org) events.emit(ORG_CHANGED, { org: next });
    },
    [key, events, org],
  );
  return [org, setOrg];
}

export interface ShellBaseOptions {
  /** Takes absolute paths. */
  navigate: (path: string, opts?: { replace?: boolean }) => void;
  /** Default: `navigator.language`. */
  locale?: string;
  /** Default: `<html data-theme>`, else `"light"`. */
  theme?: string;
  /** Called on a 401 seen by any remote's `fetch`, after `/_omale/me` is
   *  reloaded. */
  onUnauthorized?: () => void;
  /** Default: the page-wide bus. */
  events?: EventBus;
  storageKey?: string;
  /** Exposed as `ShellBase.manifest` for remotes embedding other modules'
   *  widgets. */
  manifest?: Manifest | null;
}

export function useShellBase(opts: ShellBaseOptions): {
  base: ShellBase;
  me: MeState & { reload: () => void };
} {
  const me = useMe();
  const events = opts.events ?? globalBus();
  const [org, setOrg] = useCurrentOrg(me.me, { storageKey: opts.storageKey, events });
  const { navigate, onUnauthorized: onUnauth } = opts;
  const reload = me.reload;
  const onUnauthorized = useCallback(() => {
    reload();
    onUnauth?.();
  }, [reload, onUnauth]);
  useIdentitySignal(me, org, events);
  const listener = shellConfig().listener;
  const locale = opts.locale ?? defaultLocale();
  const theme = opts.theme ?? defaultTheme();
  useEffect(() => applyDocumentLang(locale), [locale]);
  const base = useMemo<ShellBase>(
    () => ({
      me: me.me,
      org,
      setOrg,
      locale,
      theme,
      listener,
      navigate,
      onUnauthorized,
      events,
      manifest: opts.manifest,
    }),
    [me.me, org, setOrg, locale, theme, listener, navigate, onUnauthorized, events, opts.manifest],
  );
  return { base, me };
}

function defaultLocale(): string {
  return typeof navigator !== "undefined" ? navigator.language : "en";
}

function defaultTheme(): string {
  return (typeof document !== "undefined" && document.documentElement.dataset.theme) || "light";
}

export { defaultShellBase } from "./base";

/** Every shell built on the kit calls it once, next to `useShellBase`:
 *  instrumentation remotes boot and see every navigation. */
export function useBootRemotes(manifest: Manifest | null, path: string, events: EventBus = globalBus()) {
  useEffect(() => {
    if (manifest) void startBootRemotes(manifest, loadRemote, shellConfig(), events);
  }, [manifest, events]);
  // Waits for the manifest: a page is reported once, with its route.
  useEffect(() => {
    if (manifest) emitRoute(path, manifest, events);
  }, [path, manifest, events]);
}

/** `useShellBase` calls it; a shell with its own session state calls it (or
 *  `emitIdentity`) itself. */
export function useIdentitySignal(me: MeState, org: string | null, events: EventBus = globalBus()) {
  useEffect(() => {
    if (me.status === "loading") return;
    emitIdentity({ subject: me.me?.subject ?? null, operator: me.me?.operator ?? false, org }, events);
  }, [me.status, me.me, org, events]);
}
