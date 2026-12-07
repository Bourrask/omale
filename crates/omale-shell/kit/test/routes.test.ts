import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { matchRoute, resolvePath } from "../src/routes.ts";

describe("matchRoute", () => {
  const keys = ["/ui/plans", "/ui/plans/new", "/ui/plans/:id", "/ui/plans/:id/edit", "/ui/history"];

  it("keeps exact matches", () => {
    assert.deepEqual(matchRoute(keys, "/ui/plans"), { key: "/ui/plans", params: {}, rest: "" });
    assert.deepEqual(matchRoute(["/ui/todos"], "/ui/todos"), { key: "/ui/todos", params: {}, rest: "" });
  });

  it("a key owns everything below it", () => {
    assert.deepEqual(matchRoute(["/ui/todos"], "/ui/todos/42/edit"), {
      key: "/ui/todos",
      params: {},
      rest: "/42/edit",
    });
    assert.deepEqual(matchRoute(keys, "/ui/history/2024/"), { key: "/ui/history", params: {}, rest: "/2024" });
  });

  it("literal beats param, deeper beats shallower", () => {
    assert.equal(matchRoute(keys, "/ui/plans/new")?.key, "/ui/plans/new");
    assert.deepEqual(matchRoute(keys, "/ui/plans/7"), { key: "/ui/plans/:id", params: { id: "7" }, rest: "" });
    assert.deepEqual(matchRoute(keys, "/ui/plans/a%20b/edit/x"), {
      key: "/ui/plans/:id/edit",
      params: { id: "a b" },
      rest: "/x",
    });
  });

  it("segment boundaries, not string prefixes", () => {
    assert.equal(matchRoute(["/ui/plan"], "/ui/plans"), undefined);
    assert.equal(matchRoute(keys, "/ui/other"), undefined);
  });
});

describe("resolvePath", () => {
  it("absolute passes, relative lands under the base", () => {
    assert.equal(resolvePath("/ui/plans", "/ui/history"), "/ui/history");
    assert.equal(resolvePath("/ui/plans", "42"), "/ui/plans/42");
    assert.equal(resolvePath("/ui/plans/", "42/edit"), "/ui/plans/42/edit");
  });
});
