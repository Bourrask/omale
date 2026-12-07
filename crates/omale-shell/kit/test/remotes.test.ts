import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { normalizeRemote } from "../src/remotes.ts";

describe("normalizeRemote", () => {
  const Page = () => null;
  it("a component owns every path", () => {
    const r = normalizeRemote(Page);
    assert.deepEqual(r.routes, {});
    assert.equal(r.page, Page);
  });
  it("routes, widgets, or both", () => {
    assert.deepEqual(Object.keys(normalizeRemote({ routes: { "/ui/a": Page } }).routes), ["/ui/a"]);
    const w = normalizeRemote({ widgets: { card: Page } });
    assert.deepEqual(w.routes, {}, "widget-only remote");
    assert.equal(w.widgets?.card, Page);
  });
  it("rejects anything else", () => {
    for (const bad of [undefined, null, 42, {}, { routes: 1 }]) {
      assert.throws(() => normalizeRemote(bad), /neither/);
    }
  });
});
