// Canonical copy: every repo compiling upstream UI sources carries this file
// byte for byte, so edit it here in omale-ui-build and copy it out.
//
// Points `<root>/.deps/<name>` at the checkout cargo uses for each upstream
// named in package.json's `uiUpstreams`: the UI compiles exactly the
// sources of the version its Rust side links. Runs on pnpm's installing
// commands and as `node .pnpmfile.cjs`; it hooks no dependency resolution.
"use strict";

const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

const INSTALLING = new Set(["install", "i", "add", "update", "up", "upgrade", "remove", "rm", "uninstall", "dedupe"]);

function upstreams(root) {
  const pkg = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
  return pkg.uiUpstreams ?? {};
}

// Under a build script the outer cargo's jobserver fds are not inherited,
// and its target's flags and wrappers (a cross build's linker flags in
// CARGO_ENCODED_RUSTFLAGS) would make this host-side cargo's rustc probe
// fail: metadata compiles nothing and runs with none of them.
function metadataEnv() {
  const env = { ...process.env };
  for (const k of Object.keys(env)) {
    if (
      /^(CARGO_MAKEFLAGS|MAKEFLAGS|MFLAGS)$/.test(k) ||
      /^(CARGO_ENCODED_RUSTFLAGS|RUSTFLAGS|CARGO_BUILD_RUSTFLAGS|CARGO_HOST_RUSTFLAGS|CARGO_BUILD_TARGET)$/.test(k) ||
      /^(RUSTC_WRAPPER|RUSTC_WORKSPACE_WRAPPER|CARGO_BUILD_RUSTC_WRAPPER|CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER)$/.test(k) ||
      /^CARGO_TARGET_[A-Z0-9_]+_(RUSTFLAGS|LINKER|RUNNER)$/.test(k)
    )
      delete env[k];
  }
  return env;
}

// The OMALE_UI_BUILD_DIR hint keeps a UI built inside a cargo git checkout
// from re-resolving that checkout's workspace.
function crateDirs(root, crates) {
  const dirs = new Map();
  const hint = process.env.OMALE_UI_BUILD_DIR;
  if (hint) dirs.set("omale-ui-build", hint);
  if (crates.every((c) => dirs.has(c))) return dirs;
  const cargo = process.env.CARGO || "cargo";
  const out = execFileSync(cargo, ["metadata", "--format-version", "1"], {
    cwd: root,
    env: metadataEnv(),
    encoding: "utf8",
    maxBuffer: 1 << 30,
    stdio: ["ignore", "pipe", "inherit"],
  });
  for (const p of JSON.parse(out).packages) {
    if (crates.includes(p.name) && !dirs.has(p.name)) dirs.set(p.name, path.dirname(p.manifest_path));
  }
  return dirs;
}

function checkoutOf(dir) {
  for (let d = dir; ; d = path.dirname(d)) {
    if (fs.existsSync(path.join(d, "pnpm-workspace.yaml"))) return d;
    if (path.dirname(d) === d) throw new Error(`no pnpm-workspace.yaml above ${dir}`);
  }
}

function link(root) {
  const wanted = upstreams(root);
  const names = Object.keys(wanted);
  if (names.length === 0) return;
  const deps = path.join(root, ".deps");
  let dirs;
  try {
    dirs = crateDirs(root, Object.values(wanted));
  } catch (e) {
    // No cargo here (a pnpm-only step): links made earlier still serve.
    if (names.every((n) => fs.existsSync(path.join(deps, n)))) {
      console.warn(`.pnpmfile.cjs: keeping .deps/ (cargo metadata failed: ${e.message})`);
      return;
    }
    throw new Error(`.pnpmfile.cjs: locating the upstream checkouts needs cargo: ${e.message}`);
  }
  fs.mkdirSync(deps, { recursive: true });
  for (const name of names) {
    const dir = dirs.get(wanted[name]);
    if (!dir) throw new Error(`.pnpmfile.cjs: crate ${wanted[name]} (upstream ${name}) is not in the cargo graph`);
    // Relative: the same tree is mounted at another path in a dev container.
    const target = path.relative(deps, checkoutOf(dir));
    const at = path.join(deps, name);
    let current = null;
    try {
      current = fs.readlinkSync(at);
    } catch {
      // Not a link yet.
    }
    if (current === target) continue;
    const tmp = `${at}.${process.pid}.tmp`;
    fs.rmSync(tmp, { force: true });
    fs.symlinkSync(target, tmp);
    fs.renameSync(tmp, at);
  }
}

if (require.main === module) {
  link(process.argv[2] ? path.resolve(process.argv[2]) : __dirname);
} else if (process.argv.slice(2).some((a) => INSTALLING.has(a)) && !process.env.OMALE_UI_DEPS_LINKED) {
  link(__dirname);
}

module.exports = { hooks: {} };
