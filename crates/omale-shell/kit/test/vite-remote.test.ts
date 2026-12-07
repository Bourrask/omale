import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { pickSurface } from "../vite-remote.ts";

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
