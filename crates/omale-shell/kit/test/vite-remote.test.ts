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
