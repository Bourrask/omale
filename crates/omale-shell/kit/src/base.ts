import { globalBus } from "./bus";
import { readShellConfig } from "./config";
import { createShellFetch, createShellJson } from "./fetch";
import { isWired } from "./manifest";
import { resolvePath } from "./routes";
import type { ShellBase, ShellContext } from "./types";

/** Used when a shell passes no base: no subject, no org, no manifest.
 *  Navigation dispatches a `popstate` because that is what History-API
 *  routers listen to. */
export function defaultShellBase(): ShellBase {
  return {
    me: null,
    org: null,
    setOrg: () => {},
    locale: typeof navigator !== "undefined" ? navigator.language : "en",
    theme: (typeof document !== "undefined" && document.documentElement.dataset.theme) || "light",
    listener: readShellConfig().listener,
    navigate: (path, opts) => {
      if (opts?.replace) history.replaceState(null, "", path);
      else history.pushState(null, "", path);
      dispatchEvent(new PopStateEvent("popstate"));
    },
    onUnauthorized: () => {},
    events: globalBus(),
  };
}

export interface ContextPlace {
  moduleId: string;
  /** Default `/<moduleId>`. */
  mount?: string;
  path: string;
  basePath: string;
  rest: string;
  params: Record<string, string>;
}

/** Binds `fetch`/`json` to the component's own module, whatever page embeds
 *  it, and resolves relative `navigate` under `basePath`. */
export function bindShellContext(
  base: ShellBase,
  place: ContextPlace,
  f?: typeof fetch,
): ShellContext {
  const mount = place.mount ?? `/${place.moduleId}`;
  const shellFetch = createShellFetch({
    mount,
    currentOrg: () => base.org,
    onUnauthorized: () => base.onUnauthorized(),
    fetch: f,
  });
  return {
    ...base,
    moduleId: place.moduleId,
    mount,
    path: place.path,
    basePath: place.basePath,
    rest: place.rest,
    params: place.params,
    navigate: (to, opts) => base.navigate(resolvePath(place.basePath, to), opts),
    fetch: shellFetch,
    json: createShellJson(shellFetch),
    wired: (subject) => isWired(base.manifest, place.moduleId, subject),
  };
}
