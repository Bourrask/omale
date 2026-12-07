import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { bindShellContext } from "../src/base.ts";
import { createEventBus } from "../src/bus.ts";
import type { ShellBase } from "../src/types.ts";

describe("bindShellContext", () => {
  function base(calls: string[]): ShellBase {
    return {
      me: null,
      org: "acme",
      setOrg: () => {},
      locale: "en",
      theme: "light",
      listener: "app",
      navigate: (p) => calls.push(`nav ${p}`),
      onUnauthorized: () => calls.push("401"),
      events: createEventBus(),
      manifest: null,
    };
  }

  it("binds fetch to the widget's own module, navigation under the page", async () => {
    const calls: string[] = [];
    const fake = (async (url: string) => {
      calls.push(`fetch ${url}`);
      return new Response("{}", { status: url.includes("gone") ? 401 : 200 });
    }) as typeof fetch;
    const ctx = bindShellContext(
      base(calls),
      { moduleId: "billing", path: "/ui/settings/account", basePath: "/ui/settings", rest: "", params: {} },
      fake,
    );
    assert.equal(ctx.mount, "/billing");
    assert.equal(ctx.moduleId, "billing");
    assert.equal(ctx.manifest, null, "base fields carried");
    await ctx.json("/plan", { org: true });
    await ctx.fetch("/gone");
    ctx.navigate("billing");
    ctx.navigate("/ui/plans");
    assert.deepEqual(calls, [
      "fetch /billing/orgs/acme/plan",
      "fetch /billing/gone",
      "401",
      "nav /ui/settings/billing",
      "nav /ui/plans",
    ]);
    const root = bindShellContext(base([]), { moduleId: "shell", mount: "/", path: "/", basePath: "/", rest: "", params: {} });
    assert.equal(root.mount, "/");
  });
});
