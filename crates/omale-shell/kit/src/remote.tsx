import { Component, useEffect, useMemo, useState, type ComponentType, type ReactNode } from "react";
import { ShellProvider } from "./context";
import { bindShellContext, defaultShellBase } from "./base";
import { normalizeRemote } from "./remotes";
import { matchRoute } from "./routes";
import type { Remote, RemoteProps, ShellBase, ShellContext } from "./types";

// Kept to react + the React-free core: `./remote` re-exports `RemoteWidget`,
// which builds on this loader, into every remote bundle.

const cache = new Map<string, Promise<Remote>>();

async function importRemote(url: string): Promise<Remote> {
  const mod = (await import(/* @vite-ignore */ url)) as { default?: unknown };
  return normalizeRemote(mod.default);
}

export function loadRemote(url: string): Promise<Remote> {
  let p = cache.get(url);
  if (!p) {
    p = importRemote(url);
    // A failed load may succeed later (dev server restarted): don't pin it.
    p.catch(() => cache.delete(url));
    cache.set(url, p);
  }
  return p;
}

type Load = { url: string } & ({ status: "ok"; remote: Remote } | { status: "error"; error: string });

/** `null` while `url` is loading (or is `null`). */
export function useRemoteLoad(url: string | null): Load | null {
  const [load, setLoad] = useState<Load | null>(null);
  useEffect(() => {
    if (!url) return;
    let live = true;
    loadRemote(url).then(
      (remote) => live && setLoad({ url, status: "ok", remote }),
      (e: unknown) => live && setLoad({ url, status: "error", error: String(e) }),
    );
    return () => {
      live = false;
      // The next url starts out loading, never showing this one's result.
      setLoad(null);
    };
  }, [url]);
  return load && load.url === url ? load : null;
}

export function ErrorBlock({ title, detail }: { title: string; detail?: string }) {
  return (
    <div className="error-block" role="alert">
      <strong>{title}</strong>
      {detail && <pre>{detail}</pre>}
    </div>
  );
}

/** The deepest matching `routes` key, else the catch-all `page` owning the
 *  whole nav path. */
export function resolvePage(
  remote: Remote,
  navPath: string,
  location: string,
): { Page: ComponentType<RemoteProps>; basePath: string; rest: string; params: Record<string, string> } | undefined {
  const hit = matchRoute(Object.keys(remote.routes), location);
  if (hit) return { Page: remote.routes[hit.key]!, basePath: hit.key, rest: hit.rest, params: hit.params };
  if (remote.page) {
    const owned = matchRoute([navPath], location);
    return { Page: remote.page, basePath: navPath, rest: owned?.rest ?? "", params: {} };
  }
  return undefined;
}

export interface RemotePageProps {
  moduleId: string;
  /** `NavItem.entry`. */
  url: string;
  /** The nav path that selected this remote. */
  path: string;
  /** Default `path`. What lies below the nav path reaches the remote as
   *  `shell.rest` / `shell.params`. */
  location?: string;
  /** Default `/<moduleId>`. */
  mount?: string;
  /** Default `defaultShellBase()`: no subject, no org. */
  shell?: ShellBase;
}

function usePageContext({
  shell,
  moduleId,
  mount,
  path,
  resolved,
}: {
  shell?: ShellBase;
  moduleId: string;
  mount?: string;
  path: string;
  resolved: { basePath: string; rest: string; params: Record<string, string> } | undefined;
}): ShellContext {
  const base = useMemo(() => shell ?? defaultShellBase(), [shell]);
  const basePath = resolved?.basePath ?? path;
  const rest = resolved?.rest ?? "";
  const paramsKey = JSON.stringify(resolved?.params ?? {});
  return useMemo<ShellContext>(
    () =>
      bindShellContext(base, {
        moduleId,
        mount,
        path,
        basePath,
        rest,
        params: JSON.parse(paramsKey) as Record<string, string>,
      }),
    [base, moduleId, mount, path, basePath, rest, paramsKey],
  );
}

/** Never blank: loading, load failure, a missing route and a render error
 *  each show a block (classes `muted` / `error-block`, styled by the shell). */
export function RemotePage({ moduleId, url, path, location, mount, shell }: RemotePageProps) {
  const load = useRemoteLoad(url);
  const loc = location ?? path;
  const resolved = load?.status === "ok" ? resolvePage(load.remote, path, loc) : undefined;
  const ctx = usePageContext({ shell, moduleId, mount, path: loc, resolved });

  if (!load) return <p className="muted">Loading</p>;
  if (load.status === "error") {
    return <ErrorBlock title={`${moduleId}: load failed`} detail={`${url}\n${load.error}`} />;
  }
  if (!resolved) return <ErrorBlock title={`${moduleId}: no route ${loc}`} />;
  const { Page, basePath } = resolved;
  // Keyed by the owning route, not the full path: moving within a page's
  // sub-routes keeps its state (it re-renders with the new `rest`).
  return (
    <Boundary key={`${url} ${basePath}`} label={moduleId}>
      <ShellProvider value={ctx}>
        <Page shell={ctx} />
      </ShellProvider>
    </Boundary>
  );
}

export class Boundary extends Component<{ label: string; children: ReactNode }, { error: unknown }> {
  state = { error: null as unknown };

  static getDerivedStateFromError(error: unknown) {
    return { error };
  }

  render() {
    if (this.state.error != null) {
      const e = this.state.error;
      return (
        <ErrorBlock
          title={`${this.props.label}: render failed`}
          detail={e instanceof Error ? (e.stack ?? e.message) : String(e)}
        />
      );
    }
    return this.props.children;
  }
}
