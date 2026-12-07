// Each surface (user, operator) is its own Vite build with one entry:
// operator code is never served on the app listener. React stays a bare
// import everywhere, for the shell's import map to hand every remote the
// shell's single React copy.
import type { Plugin, UserConfig } from "vite";

export type Surface = "user" | "operator";

export interface OmaleRemoteOptions {
  module: string;
  /** Must equal the Rust `UiSurface.entry`, which the host resolves through
   *  the build manifest. */
  entries: Partial<Record<Surface, string>>;
  port?: number;
  /** Added to the defaults; linked kits resolve their imports from this
   *  project and need no node_modules of their own. */
  dedupe?: string[];
}

const SHARED = /^react(-dom)?(\/.*)?$/;
const PROXY = "/@shared/";
const DEDUPE = ["react", "react-dom", "@omale/shell-kit", "i18next"];

// The shell's jsx-dev-runtime shim has no default export.
const reexport = (spec: string) => {
  const from = JSON.stringify(spec);
  return spec.endsWith("jsx-dev-runtime")
    ? `export * from ${from};`
    : `export * from ${from}; export { default } from ${from};`;
};

/** `--mode <surface>`, or the only declared surface. */
export function pickSurface(
  entries: Partial<Record<Surface, string>>,
  mode: string,
): Surface {
  const declared = (Object.keys(entries) as Surface[]).filter((s) => entries[s]);
  if (declared.includes(mode as Surface)) return mode as Surface;
  if (declared.length === 1) return declared[0]!;
  throw new Error(
    `omaleRemote: build with --mode <surface> (one of ${declared.join(", ") || "none declared"})`,
  );
}

export function omaleRemote(options: OmaleRemoteOptions): Plugin[] {
  const base = `/${options.module}/_ui/`;
  const dedupe = [...DEDUPE, ...(options.dedupe ?? [])];
  const config = (user: UserConfig, env: { command: string; mode: string }): UserConfig => {
    const common: UserConfig = {
      resolve: { dedupe },
      // Linked packages are TS source: serve them as-is, never pre-bundled.
      optimizeDeps: { exclude: ["react", "react-dom", "@omale/shell-kit", ...(options.dedupe ?? [])] },
    };
    if (env.command !== "build") {
      return {
        ...common,
        base: "/",
        // The shell page (another origin) imports the entry cross-origin.
        server: {
          port: options.port,
          strictPort: options.port !== undefined,
          cors: true,
          // Vite's default `localhost` may resolve to ::1 alone, where the
          // documented 127.0.0.1 entry URL finds nothing.
          ...(user.server?.host === undefined ? { host: "127.0.0.1" } : {}),
        },
      };
    }
    const surface = pickSurface(options.entries, env.mode);
    return {
      ...common,
      base,
      build: {
        // No outDir: omale-remote-build (or omale-ui-build) passes one, which
        // a plugin value would override.
        manifest: true,
        // The shell imports the entry itself; no preload polyfill needed.
        modulePreload: false,
        rollupOptions: {
          input: { main: options.entries[surface]! },
          external: [SHARED],
          // App builds drop entry exports by default; the shell reads `default`.
          preserveEntrySignatures: "strict",
          output: { format: "es" },
        },
      },
    };
  };

  // Vite's dev server rewrites even external bare specifiers to /@id/…,
  // which would bypass the shell's import map. Serving a raw re-export
  // module instead keeps a bare import the browser maps.
  const devShared: Plugin = {
    name: "omale-remote-shared-dev",
    apply: "serve",
    enforce: "pre",
    resolveId: (id) => (SHARED.test(id) ? { id: PROXY + id, external: true } : null),
    load: (id) => (id.startsWith(PROXY) ? reexport(id.slice(PROXY.length)) : null),
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const url = (req as { url?: string }).url ?? "";
        const spec = url.startsWith(PROXY)
          ? decodeURIComponent(url.slice(PROXY.length).split("?")[0]!)
          : "";
        if (!SHARED.test(spec)) return next();
        res.setHeader("Content-Type", "text/javascript");
        res.setHeader("Access-Control-Allow-Origin", "*");
        res.end(reexport(spec));
      });
    },
  };

  return [{ name: "omale-remote", enforce: "pre", config }, devShared];
}
