import assert from "node:assert/strict";
import { beforeEach, describe, it } from "node:test";
import { createEventBus } from "../src/bus.ts";
import {
  CONSENT_CHANGED,
  IDENTIFY,
  ROUTE_CHANGED,
  TRACK,
  bootModules,
  consent,
  emitIdentity,
  emitRoute,
  instrument,
  setConsent,
  startBootRemotes,
  track,
} from "../src/instrument.ts";
import { normalizeRemote } from "../src/remotes.ts";
import type { BootContext, EventBus, Manifest, Remote } from "../src/types.ts";

const manifest = (boot: Record<string, "enabled" | "locked">): Manifest => ({
  shared: {},
  modules: [
    {
      id: "plans",
      mount: "/plans",
      ui: { entry: "/plans/_ui/plans.js", nav: [{ label: "Plans", path: "/ui/plans" }], state: "enabled" },
    },
    ...Object.entries(boot).map(([id, state]) => ({
      id,
      mount: `/${id}`,
      ui: { entry: `/${id}/_ui/${id}.js`, nav: [], state, boot: true },
    })),
  ],
});

// The kit keeps its state on `globalThis`: start every test from scratch.
beforeEach(() => {
  delete (globalThis as Record<symbol, unknown>)[Symbol.for("omale.shell-kit.instrument")];
});

function recorder(bus: EventBus, topic: string): unknown[] {
  const seen: unknown[] = [];
  bus.on(topic, (d) => seen.push(d));
  return seen;
}

describe("signals", () => {
  it("route-changed names the owning nav entry, once per change", () => {
    const bus = createEventBus();
    const seen = recorder(bus, ROUTE_CHANGED);
    const m = manifest({});
    emitRoute("/ui/plans/42", m, bus);
    emitRoute("/ui/plans/42", m, bus);
    emitRoute("/elsewhere", m, bus);
    assert.deepEqual(seen, [
      { path: "/ui/plans/42", route: "/ui/plans" },
      { path: "/elsewhere", route: null },
    ]);
  });

  it("identify fires on sign-in, org switch and sign-out only", () => {
    const bus = createEventBus();
    const seen = recorder(bus, IDENTIFY);
    emitIdentity({ subject: "alice", operator: false, org: "acme" }, bus);
    emitIdentity({ subject: "alice", operator: false, org: "acme" }, bus);
    emitIdentity({ subject: "alice", operator: false, org: "globex" }, bus);
    emitIdentity({ subject: null, operator: false, org: null }, bus);
    assert.equal(seen.length, 3);
  });

  it("consent is per product-named category, unknown until the product records it", () => {
    const bus = createEventBus();
    const seen = recorder(bus, CONSENT_CHANGED);
    assert.equal(consent("measurement"), "unknown");
    setConsent("measurement", "granted", bus);
    setConsent("measurement", "granted", bus);
    setConsent("personalisation", "denied", bus);
    assert.equal(consent("measurement"), "granted");
    assert.equal(consent("personalisation"), "denied");
    assert.equal(consent("elsewhere"), "unknown");
    assert.deepEqual(seen, [
      { category: "measurement", value: "granted" },
      { category: "personalisation", value: "denied" },
    ]);
  });

  it("track keeps snake_case names and scalar properties only", () => {
    const bus = createEventBus();
    const seen = recorder(bus, TRACK);
    const warn = console.warn;
    console.warn = () => {};
    try {
      assert.equal(track("Plan Upgraded", {}, bus), false);
    } finally {
      console.warn = warn;
    }
    assert.equal(track("plan_upgraded", { tier: "pro", seats: 3, trial: false, nested: { a: 1 }, none: null }, bus), true);
    assert.deepEqual(seen, [{ name: "plan_upgraded", properties: { tier: "pro", seats: 3, trial: false, none: null } }]);
  });
});

describe("boot remotes", () => {
  it("lists enabled boot modules only", () => {
    assert.deepEqual(
      bootModules(manifest({ beacon: "enabled", gated: "locked" })).map((m) => m.id),
      ["beacon"],
    );
  });

  it("boots each once, with the latest signals and a handle registry", async () => {
    const bus = createEventBus();
    emitIdentity({ subject: "alice", operator: false, org: "acme" }, bus);
    setConsent("measurement", "denied", bus);
    const calls: BootContext[] = [];
    const remote: Remote = {
      routes: {},
      boot: (ctx) => {
        calls.push(ctx);
        ctx.provide("vendor", { ok: true });
      },
    };
    const config = { remoteOverrides: {}, listener: "app" as const };
    const load = async () => remote;
    await startBootRemotes(manifest({ beacon: "enabled" }), load, config, bus);
    await startBootRemotes(manifest({ beacon: "enabled" }), load, config, bus);
    assert.equal(calls.length, 1);
    const ctx = calls[0]!;
    assert.equal(ctx.moduleId, "beacon");
    assert.equal(ctx.mount, "/beacon");
    assert.deepEqual(ctx.identity(), { subject: "alice", operator: false, org: "acme" });
    assert.equal(ctx.consent("measurement"), "denied");
    assert.equal(ctx.consent("elsewhere"), "unknown");
    emitRoute("/ui/plans", manifest({}), bus);
    assert.deepEqual(ctx.route(), { path: "/ui/plans", route: "/ui/plans" });
    assert.deepEqual(instrument("vendor"), { ok: true });
    assert.equal(instrument("absent"), null);
  });

  it("a failing or boot-less remote never breaks the others", async () => {
    const bus = createEventBus();
    const booted: string[] = [];
    const error = console.error;
    console.error = () => {};
    try {
      await startBootRemotes(
        manifest({ broken: "enabled", empty: "enabled", fine: "enabled" }),
        async (url) => {
          if (url.includes("broken")) throw new Error("network");
          if (url.includes("empty")) return { routes: {} };
          return { routes: {}, boot: () => void booted.push("fine") };
        },
        { remoteOverrides: {}, listener: "app" },
        bus,
      );
    } finally {
      console.error = error;
    }
    assert.deepEqual(booted, ["fine"]);
  });

  it("a boot-only default export is a valid remote", () => {
    const boot = () => {};
    assert.equal(normalizeRemote({ boot }).boot, boot);
  });
});
