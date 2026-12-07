import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { omaleRemote, pickSurface } from "../vite-remote.ts";

describe("pickSurface", () => {
  const both = { user: "src/user.tsx", operator: "src/operator.tsx" };
  it("takes the surface named by --mode", () => {
    assert.equal(pickSurface(both, "operator"), "operator");
    assert.equal(pickSurface(both, "user"), "user");
  });
  it("falls back to the only declared surface", () => {
    assert.equal(pickSurface({ operator: "src/main.tsx" }, "production"), "operator");
  });
  it("refuses an ambiguous or undeclared mode", () => {
    assert.throws(() => pickSurface(both, "production"), /--mode/);
    assert.throws(() => pickSurface({}, "user"), /--mode/);
  });
});

describe("omaleRemote", () => {
  // The host serves every module's UI there, root-mounted routes or not.
  it("builds for the module's /<id>/_ui/ base", () => {
    const [plugin] = omaleRemote({ module: "tasks", entries: { user: "src/user.tsx" } });
    const config = plugin!.config as (c: object, e: { command: string; mode: string }) => { base?: string };
    assert.equal(config({}, { command: "build", mode: "user" }).base, "/tasks/_ui/");
  });
});

describe("omaleRemote dev server", () => {
  type Cfg = { server?: { host?: string | boolean } };
  const serve = (user: Cfg) => {
    const [plugin] = omaleRemote({ module: "tasks", entries: { user: "src/user.tsx" }, port: 5180 });
    const config = plugin!.config as (c: Cfg, e: { command: string; mode: string }) => Cfg;
    return config(user, { command: "serve", mode: "development" });
  };

  // Vite's default `localhost` may resolve to ::1 alone, where the
  // documented 127.0.0.1 entry URL finds nothing.
  it("listens on 127.0.0.1 by default", () => {
    assert.equal(serve({}).server?.host, "127.0.0.1");
  });

  it("keeps a host the project or --host chose", () => {
    assert.equal(serve({ server: { host: "0.0.0.0" } }).server?.host, undefined);
    assert.equal(serve({ server: { host: true } }).server?.host, undefined);
  });
});
