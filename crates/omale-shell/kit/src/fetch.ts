import type { ShellFetchInit } from "./types";

/** Carries the server's `{"error": …}` message when there is one. */
export class ShellHttpError extends Error {
  readonly status: number;
  readonly body: unknown;
  constructor(status: number, message: string, body: unknown) {
    super(message);
    this.name = "ShellHttpError";
    this.status = status;
    this.body = body;
  }
}

/** `/<mount>[/orgs/<org>]<path>`. `org: true` means the current org and
 *  throws when there is none. */
export function apiUrl(
  mount: string,
  path: string,
  opts: { org?: boolean | string; absolute?: boolean; currentOrg?: string | null } = {},
): string {
  if (opts.absolute) return path;
  const prefix = mount === "/" ? "" : mount.replace(/\/$/, "");
  const p = path === "" || path.startsWith("/") || path.startsWith("?") ? path : `/${path}`;
  const org = orgOf(opts, `${prefix}${p}`);
  return org ? `${prefix}/orgs/${encodeURIComponent(org)}${p}` : `${prefix}${p}`;
}

function orgOf(opts: { org?: boolean | string; currentOrg?: string | null }, url: string): string | undefined {
  if (opts.org === true) {
    if (!opts.currentOrg) throw new Error(`no current org for ${url}`);
    return opts.currentOrg;
  }
  return typeof opts.org === "string" ? opts.org : undefined;
}

export interface FetchDeps {
  mount: string;
  currentOrg: () => string | null;
  onUnauthorized: () => void;
  fetch?: typeof fetch;
}

/** A 401 is reported to the shell and still returned. */
export function createShellFetch(deps: FetchDeps) {
  return async (path: string, init: ShellFetchInit = {}): Promise<Response> => {
    const { org, absolute, jsonBody, ...rest } = init;
    const url = apiUrl(deps.mount, path, { org, absolute, currentOrg: deps.currentOrg() });
    const req: RequestInit = { credentials: "same-origin", ...rest };
    if (jsonBody !== undefined) {
      const headers = new Headers(rest.headers);
      if (!headers.has("content-type")) headers.set("content-type", "application/json");
      req.headers = headers;
      req.body = JSON.stringify(jsonBody);
    }
    const res = await (deps.fetch ?? fetch)(url, req);
    if (res.status === 401) deps.onUnauthorized();
    return res;
  };
}

/** Throws `ShellHttpError` on a non-2xx status. An empty body yields
 *  `undefined`. */
export function createShellJson(shellFetch: ReturnType<typeof createShellFetch>) {
  return async <T>(path: string, init?: ShellFetchInit): Promise<T> => {
    const res = await shellFetch(path, init);
    const text = await res.text();
    let body: unknown = undefined;
    if (text !== "") {
      try {
        body = JSON.parse(text);
      } catch {
        body = text;
      }
    }
    if (!res.ok) {
      const message =
        typeof body === "object" && body !== null && "error" in body
          ? String((body as { error: unknown }).error)
          : `HTTP ${res.status}`;
      throw new ShellHttpError(res.status, message, body);
    }
    return body as T;
  };
}
