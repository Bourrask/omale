// The shell owns the page's React. Emitting it as vendor entries in the same
// Rollup graph as the shell makes the shell's own `react` import and the
// import-map entry one chunk URL: one React instance for the shell and every
// module remote. `omale_shell::Bundle` finds these entries by name.
import { createRequire } from "node:module";
import path from "node:path";
import type { Plugin } from "vite";

export interface OmaleShellOptions {
  /** Must match the Rust `Bundle`'s base, e.g. "/_web/". */
  base: string;
  /** Default "src/main.tsx". */
  entry?: string;
  /** A file of the Vite public dir linked as the page icon, e.g.
   *  "favicon.svg"; served under `base` like every asset. */
  icon?: string;
}

/** Entry names can't hold `/`: a stem spells the specifier with `-`. */
const REEXPORTS: Record<string, string> = {
  react: "react",
  "react-dom": "react-dom",
  "react-dom-client": "react-dom/client",
  "react-jsx-runtime": "react/jsx-runtime",
};
const VENDOR = [...Object.keys(REEXPORTS), "react-jsx-dev-runtime"];
const VIRTUAL = "virtual:omale-vendor/";

// The shared React is a production build, whose jsx-dev-runtime exports
// `jsxDEV = undefined`. Remotes served by a Vite dev server (remote
// overrides) compile JSX to `jsxDEV`; route it to the production `jsx`.
const JSX_DEV_RUNTIME = `import { jsx, jsxs, Fragment } from "react/jsx-runtime";
export { Fragment };
export function jsxDEV(type, props, key, isStaticChildren) {
  return (isStaticChildren ? jsxs : jsx)(type, props, key);
}`;

export function omaleShell(options: OmaleShellOptions): Plugin {
  const base = options.base.endsWith("/") ? options.base : `${options.base}/`;
  const entry = options.entry ?? "src/main.tsx";
  let root = process.cwd();
  return {
    name: "omale-shell",
    enforce: "pre",
    config: () => ({
      base,
      resolve: {
        // The kit is linked from outside the project (link: dependency): its
        // own `react` imports must resolve to the project's single copy.
        dedupe: ["react", "react-dom"],
      },
      build: {
        // No outDir: omale-ui-build passes --outDir into cargo's OUT_DIR, which
        // a plugin value would override.
        manifest: true,
        rollupOptions: {
          input: {
            main: entry,
            ...Object.fromEntries(VENDOR.map((v) => [`vendor-${v}`, VIRTUAL + v])),
          },
          // Vendor entries are consumed by remotes by name: keep every export.
          preserveEntrySignatures: "strict",
          output: { format: "es" },
        },
      },
    }),
    configResolved(config) {
      root = config.root;
    },
    resolveId: (id) => (id.startsWith(VIRTUAL) ? `\0${id}` : null),
    // `export * from "react"` yields NO named exports: react is CommonJS and
    // Rollup can't see its names statically. Remotes need real ESM bindings
    // (`import { useState } from "react"`): each shim's body is generated
    // from the package's actual export names, read from the PROJECT's copy.
    load(id) {
      if (!id.startsWith(`\0${VIRTUAL}`)) return null;
      const stem = id.slice(VIRTUAL.length + 1);
      if (stem === "react-jsx-dev-runtime") return JSX_DEV_RUNTIME;
      const spec = REEXPORTS[stem];
      if (!spec) this.error(`unknown vendor shim '${stem}'`);
      const require = createRequire(path.join(root, "package.json"));
      const names = Object.keys(require(spec) as object).filter(
        (k) => k !== "default" && /^[A-Za-z_$][\w$]*$/.test(k),
      );
      return [
        `import m from ${JSON.stringify(spec)};`,
        `export const { ${names.join(", ")} } = m;`,
        `export default m;`,
      ].join("\n");
    },
    generateBundle(_, bundle) {
      const main = Object.values(bundle).find(
        (c) => c.type === "chunk" && c.isEntry && c.name === "main",
      );
      if (!main || main.type !== "chunk") return this.error("no main entry chunk");
      const css = [...(main.viteMetadata?.importedCss ?? [])];
      this.emitFile({
        type: "asset",
        fileName: "index.html",
        source: shellIndexHtml({ base, entry: main.fileName, css, icon: options.icon }),
      });
    },
  };
}

/** Opted out of browser machine translation: a translator swaps React-owned
 *  text nodes for its own wrappers, after which React can no longer replace
 *  them. No static `lang`: `applyDocumentLang` sets it from the shell locale. */
export function shellIndexHtml(opts: { base: string; entry: string; css: string[]; icon?: string }): string {
  const icon = opts.icon ? `    <link rel="icon" href="${opts.base}${opts.icon}" />\n` : "";
  const links = icon + opts.css.map((f) => `    <link rel="stylesheet" href="${opts.base}${f}" />\n`).join("");
  return `<!doctype html>
<html translate="no">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <meta name="google" content="notranslate" />
    <title>omale</title>
${links}    <script type="module" src="${opts.base}${opts.entry}"></script>
  </head>
  <body>
    <div id="root"></div>
  </body>
</html>
`;
}
