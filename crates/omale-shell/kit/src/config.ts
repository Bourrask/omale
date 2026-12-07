import type { ShellConfig } from "./types";

/** Defaults when the page wasn't served by the host (e.g. a Vite dev
 *  server). */
export function readShellConfig(): ShellConfig {
  const g = globalThis as unknown as { __OMALE_SHELL__?: ShellConfig };
  return g.__OMALE_SHELL__ ?? { title: "omale", remoteOverrides: {}, listener: "app" };
}

export function shellConfig(): ShellConfig {
  return readShellConfig();
}

/** The served page claims no static language; the shell keeps `<html
 *  lang>` true to what it renders. An empty locale is left alone. */
export function applyDocumentLang(
  locale: string,
  doc: { documentElement: { lang: string } } | undefined = typeof document !== "undefined" ? document : undefined,
): void {
  if (doc && locale) doc.documentElement.lang = locale;
}
