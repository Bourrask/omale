import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { ENTITLEMENT_CHANGED, ENTITLEMENT_REFETCH_DELAYS, createEventBus, onEntitlementChanged, scheduleAt, globalBus } from "../src/bus.ts";

describe("event bus", () => {
  it("delivers by topic, unsubscribes, isolates failing handlers", () => {
    const bus = createEventBus();
    const seen: unknown[] = [];
    const off = bus.on("history-saved", (d) => seen.push(d));
    bus.on("history-saved", () => {
      throw new Error("boom");
    });
    bus.on("history-saved", (d) => seen.push(["second", d]));
    bus.on("org-changed", () => seen.push("wrong topic"));
    const error = console.error;
    console.error = () => {};
    try {
      bus.emit("history-saved", 1);
      off();
      bus.emit("history-saved", 2);
    } finally {
      console.error = error;
    }
    assert.deepEqual(seen, [1, ["second", 1], ["second", 2]]);
  });

  it("the global bus is one per page, whoever asks", () => {
    assert.equal(globalBus(), globalBus());
    const key = Symbol.for("omale.shell-kit.bus");
    assert.equal((globalThis as unknown as Record<symbol, unknown>)[key], globalBus());
  });
});

describe("entitlement refetch", () => {
  // A manual clock: `schedule` records timers, `advance` fires the due ones.
  function clock() {
    let now = 0;
    let timers: { at: number; fn: () => void; live: boolean }[] = [];
    return {
      schedule(fn: () => void, ms: number) {
        const t = { at: now + ms, fn, live: true };
        timers.push(t);
        return () => {
          t.live = false;
        };
      },
      advance(ms: number) {
        now += ms;
        for (const t of timers.filter((t) => t.live && t.at <= now)) {
          t.live = false;
          t.fn();
        }
        timers = timers.filter((t) => t.live);
      },
    };
  }

  it("scheduleAt calls once per delay and cancels the rest", () => {
    const c = clock();
    let n = 0;
    const cancel = scheduleAt([0, 300, 1000], () => n++, c.schedule);
    c.advance(0);
    assert.equal(n, 1);
    c.advance(300);
    assert.equal(n, 2);
    cancel();
    c.advance(5000);
    assert.equal(n, 2);
  });

  it("refetches several times after the event, a new event restarts, unsubscribe stops", () => {
    const c = clock();
    const bus = createEventBus();
    let n = 0;
    const off = onEntitlementChanged(bus, () => n++, ENTITLEMENT_REFETCH_DELAYS, c.schedule);
    assert.ok(ENTITLEMENT_REFETCH_DELAYS.length > 1, "more than one refetch");
    bus.emit(ENTITLEMENT_CHANGED);
    c.advance(0);
    assert.equal(n, 1, "at once");
    c.advance(300);
    assert.equal(n, 2);
    // Again mid-series: the pending ones are replaced by a fresh series.
    bus.emit(ENTITLEMENT_CHANGED);
    c.advance(0);
    assert.equal(n, 3);
    c.advance(10_000);
    assert.equal(n, 3 + ENTITLEMENT_REFETCH_DELAYS.length - 1);
    const before = n;
    bus.emit(ENTITLEMENT_CHANGED);
    off();
    c.advance(10_000);
    assert.equal(n, before, "unsubscribed: nothing more");
    bus.emit(ENTITLEMENT_CHANGED);
    c.advance(10_000);
    assert.equal(n, before);
  });
});
