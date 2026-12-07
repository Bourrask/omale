import type { EventBus, EventHandler } from "./types";

export const ORG_CHANGED = "org-changed";

/** Emitted by a remote after anything that may change entitlements (a
 *  checkout, a plan change, a cancellation); the shell refetches its
 *  manifest and locked nav entries open or close. */
export const ENTITLEMENT_CHANGED = "entitlement-changed";

/** Names the record on screen: a shell's breadcrumbs can show the name in
 *  place of the id in the URL. Emitted with `usePageTitle`. */
export const PAGE_TITLE = "page-title";

export interface PageTitle {
  path: string;
  title: string | null;
}

/** Several refetches, not one: the change reaches the host's gate
 *  asynchronously (outbox → relay → fold), and an immediate refetch usually
 *  still sees the old state. */
export const ENTITLEMENT_REFETCH_DELAYS: readonly number[] = [0, 300, 1000, 2500, 5000];

/** Returns a cancel function. Injectable: tests need no real timers. */
export type Schedule = (fn: () => void, ms: number) => () => void;

const timeout: Schedule = (fn, ms) => {
  const h = setTimeout(fn, ms);
  return () => clearTimeout(h);
};

/** Returns a cancel function that drops every call not made yet. */
export function scheduleAt(delays: readonly number[], fn: () => void, schedule: Schedule = timeout): () => void {
  const cancels = delays.map((ms) => schedule(fn, ms));
  return () => {
    for (const c of cancels) c();
  };
}

/** A new event restarts the series. The returned unsubscribe also cancels
 *  pending calls. */
export function onEntitlementChanged(
  bus: EventBus,
  fn: () => void,
  delays: readonly number[] = ENTITLEMENT_REFETCH_DELAYS,
  schedule: Schedule = timeout,
): () => void {
  let cancel = () => {};
  const off = bus.on(ENTITLEMENT_CHANGED, () => {
    cancel();
    cancel = scheduleAt(delays, fn, schedule);
  });
  return () => {
    off();
    cancel();
  };
}

/** Handlers run synchronously in subscription order; a throwing handler is
 *  logged and never stops the others: one remote's bug can't break
 *  another's cache invalidation. */
export function createEventBus(): EventBus {
  const topics = new Map<string, Set<EventHandler>>();
  return {
    emit(topic, detail) {
      for (const handler of [...(topics.get(topic) ?? [])]) {
        try {
          handler(detail);
        } catch (e) {
          console.error(`omale shell event '${topic}': handler failed`, e);
        }
      }
    },
    on(topic, handler) {
      let set = topics.get(topic);
      if (!set) topics.set(topic, (set = new Set()));
      // Wrap: the same function subscribed twice is two subscriptions.
      const entry: EventHandler = (d) => handler(d);
      set.add(entry);
      return () => {
        set.delete(entry);
        if (set.size === 0 && topics.get(topic) === set) topics.delete(topic);
      };
    },
  };
}

/** Kept on `globalThis`: the shell and every remote share it even though
 *  each bundles its own copy of the kit. */
export function globalBus(): EventBus {
  const g = globalThis as unknown as Record<symbol, EventBus | undefined>;
  const key = Symbol.for("omale.shell-kit.bus");
  return (g[key] ??= createEventBus());
}
