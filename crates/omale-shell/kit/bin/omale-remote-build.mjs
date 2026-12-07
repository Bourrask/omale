#!/usr/bin/env node
// Usage: omale-remote-build <surface…> [--outDir <dir>]  (each surface lands in <dir>/<surface>/)
//
// Vite is resolved from the invoking project: the kit is a link: dependency
// with no node_modules of its own.
import { createRequire } from "node:module";
import path from "node:path";
import { pathToFileURL } from "node:url";

const argv = process.argv.slice(2);
const surfaces = [];
let outDir = "dist";
for (let i = 0; i < argv.length; i++) {
  const a = argv[i];
  if (a === "--outDir") outDir = argv[++i];
  else if (a.startsWith("--outDir=")) outDir = a.slice("--outDir=".length);
  else if (a === "--emptyOutDir") continue;
  else if (a.startsWith("-")) {
    console.error(`omale-remote-build: unknown flag ${a}`);
    process.exit(2);
  } else surfaces.push(a);
}
if (surfaces.length === 0 || !outDir) {
  console.error("usage: omale-remote-build <surface…> [--outDir <dir>]");
  process.exit(2);
}

const require = createRequire(path.join(process.cwd(), "package.json"));
const { build } = await import(pathToFileURL(require.resolve("vite")).href);
for (const surface of surfaces) {
  await build({
    mode: surface,
    build: { outDir: path.resolve(outDir, surface), emptyOutDir: true },
  });
}
