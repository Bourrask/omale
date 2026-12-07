import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { bindShellContext } from "../src/base.ts";
import { createEventBus } from "../src/bus.ts";
import { ShellHttpError } from "../src/fetch.ts";
import { fetchManifestIn, isStaleOrg, navItems, widgetItems, findWidget, isWired } from "../src/manifest.ts";
import type { Manifest } from "../src/types.ts";

describe("fetchManifestIn / isStaleOrg", () => {
  const respond = (status: number, body: unknown = {}) =>
    (async (url: string) => {
      seen.push(url);
      return new Response(JSON.stringify(body), { status });
    }) as unknown as typeof fetch;
  let seen: string[] = [];

  it("asks for the org's manifest, root-relative", async () => {
    seen = [];
    await fetchManifestIn("a b", respond(200, { modules: [] }));
    await fetchManifestIn(null, respond(200, { modules: [] }));
    assert.deepEqual(seen, ["/manifest.json?org=a%20b", "/manifest.json"]);
  });

  it("a 403 for an org is a stale org (membership revoked); nothing else is", async () => {
    const err = await fetchManifestIn("acme", respond(403, { error: "not_a_member" })).catch((e) => e);
    assert.ok(err instanceof ShellHttpError);
    assert.equal(err.status, 403);
    assert.equal(err.message, "not_a_member");
    assert.equal(isStaleOrg(err, "acme"), true);
    assert.equal(isStaleOrg(err, null), false);
    const other = await fetchManifestIn("acme", respond(500)).catch((e) => e);
    assert.equal(isStaleOrg(other, "acme"), false);
    assert.equal(isStaleOrg(new Error("x"), "acme"), false);
  });
});

describe("navItems", () => {
  const manifest: Manifest = {
    shared: {},
    modules: [
      {
        id: "plans",
        mount: "/plans",
        ui: {
          entry: "/plans/_ui/user.js",
          state: "enabled",
          nav: [
            { label: "Plans", path: "/ui/plans" },
            { label: "Pro", path: "/ui/plans/pro", feature: "pro", state: "locked" },
            { label: "Lite", path: "/ui/plans/lite", feature: "lite", state: "enabled" },
          ],
        },
      },
      {
        id: "gone",
        mount: "/gone",
        ui: { entry: "/gone/_ui/user.js", state: "locked", nav: [{ label: "Gone", path: "/ui/gone", state: "enabled" }] },
      },
      { id: "headless", mount: "/headless", ui: null },
    ],
  };
  const config = { title: "t", remoteOverrides: { plans: "http://localhost:5173/src/user.tsx" }, listener: "app" as const };

  it("locks an entry the host marks locked inside an enabled module", () => {
    const items = navItems(manifest, config);
    assert.deepEqual(
      items.map((i) => [i.path, i.locked]),
      [
        ["/ui/plans", false],
        ["/ui/plans/pro", true],
        ["/ui/plans/lite", false],
        ["/ui/gone", true],
      ],
    );
    assert.equal(items[0].entry, "http://localhost:5173/src/user.tsx", "remote override applied");
    assert.equal(items[3].entry, "/gone/_ui/user.js");
  });
});

describe("widgets", () => {
  const manifest: Manifest = {
    shared: {},
    modules: [
      {
        id: "billing",
        mount: "/billing",
        ui: {
          entry: "/billing/_ui/user.js",
          state: "enabled",
          nav: [],
          widgets: [
            { name: "plan-card", feature: null, state: "enabled" },
            { name: "usage", feature: "reports", state: "locked" },
          ],
        },
      },
      {
        id: "premium",
        mount: "/",
        ui: {
          entry: "/_ui/premium.js",
          state: "locked",
          nav: [],
          widgets: [{ name: "teaser", feature: null, state: "enabled" }],
        },
      },
      // A module without widgets: no key at all.
      { id: "todos", mount: "/todos", ui: { entry: "/todos/_ui/user.js", state: "enabled", nav: [] } },
      { id: "headless", mount: "/headless", ui: null },
    ],
  };
  const config = { remoteOverrides: { billing: "http://localhost:5174/src/user.tsx" } };

  it("flattens widgets, locking by module and by widget gate", () => {
    assert.deepEqual(
      widgetItems(manifest, config).map((w) => [w.moduleId, w.name, w.feature, w.locked, w.mount]),
      [
        ["billing", "plan-card", null, false, "/billing"],
        ["billing", "usage", "reports", true, "/billing"],
        ["premium", "teaser", null, true, "/"],
      ],
    );
  });

  it("finds one widget, override applied; absent is undefined", () => {
    assert.equal(findWidget(manifest, config, "billing", "plan-card")?.entry, "http://localhost:5174/src/user.tsx");
    assert.equal(findWidget(manifest, config, "premium", "teaser")?.entry, "/_ui/premium.js");
    assert.equal(findWidget(manifest, config, "billing", "nope"), undefined);
    assert.equal(findWidget(manifest, config, "todos", "plan-card"), undefined);
    assert.equal(findWidget(manifest, config, "missing", "plan-card"), undefined);
  });
});

describe("wiring", () => {
  const manifest: Manifest = {
    shared: {},
    modules: [
      {
        id: "desk",
        mount: "/desk",
        ui: null,
        wired: { "omale.subscription.changed": false, "omale.membership.changed": true },
      },
      { id: "plain", mount: "/plain", ui: null },
    ],
  };

  it("answers from the module's own read edges", () => {
    assert.equal(isWired(manifest, "desk", "omale.membership.changed"), true);
    assert.equal(isWired(manifest, "desk", "omale.subscription.changed"), false);
  });

  it("stands down when the manifest does not say (unknown edge, module, or no manifest)", () => {
    assert.equal(isWired(manifest, "desk", "omale.grant"), false);
    assert.equal(isWired(manifest, "plain", "omale.grant"), false);
    assert.equal(isWired(manifest, "absent", "omale.grant"), false);
    assert.equal(isWired(null, "desk", "omale.membership.changed"), false);
  });

  it("the bound shell context asks for its own module", () => {
    const shell = bindShellContext(
      {
        me: null,
        org: null,
        setOrg: () => {},
        locale: "en",
        theme: "light",
        listener: "app",
        navigate: () => {},
        onUnauthorized: () => {},
        events: createEventBus(),
        manifest,
      },
      { moduleId: "desk", path: "/ui/tickets", basePath: "/ui/tickets", rest: "", params: {} },
    );
    assert.equal(shell.wired("omale.membership.changed"), true);
    assert.equal(shell.wired("omale.subscription.changed"), false);
  });
});
