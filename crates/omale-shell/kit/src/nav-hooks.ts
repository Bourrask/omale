import { useCallback, useEffect, useMemo, useState } from "react";
import { BADGE_REFRESH_MS, fetchBadges } from "./nav";
import type { NavBadge } from "./types";

/** Refreshed on mount, every `intervalMs` and on window focus, one request
 *  per distinct URL. A URL that fails simply has no badge. */
export function useNavBadges(urls: readonly string[], intervalMs: number = BADGE_REFRESH_MS): Record<string, NavBadge> {
  const key = [...new Set(urls)].sort().join("\n");
  const [badges, setBadges] = useState<Record<string, NavBadge>>({});
  // An empty list drops every badge at once, without waiting on an effect.
  const [prevKey, setPrevKey] = useState(key);
  if (key !== prevKey) {
    setPrevKey(key);
    if (!key) setBadges({});
  }
  useEffect(() => {
    if (!key) return;
    const list = key.split("\n");
    let live = true;
    const load = () =>
      void fetchBadges(list).then((got) => {
        if (live) setBadges((prev) => (JSON.stringify(prev) === JSON.stringify(got) ? prev : got));
      });
    load();
    const timer = setInterval(load, intervalMs);
    addEventListener("focus", load);
    return () => {
      live = false;
      clearInterval(timer);
      removeEventListener("focus", load);
    };
  }, [key, intervalMs]);
  return badges;
}

function readSet(storageKey: string): Set<string> {
  try {
    const raw = localStorage.getItem(storageKey);
    const parsed: unknown = raw ? JSON.parse(raw) : [];
    return new Set(Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === "string") : []);
  } catch {
    return new Set();
  }
}

/** Persisted in `localStorage`; lasts for the page when storage is
 *  unavailable. */
export function useStoredSet(storageKey: string): [ReadonlySet<string>, (key: string, on: boolean) => void] {
  const [set, setSet] = useState<Set<string>>(() => readSet(storageKey));
  const toggle = useCallback(
    (key: string, on: boolean) =>
      setSet((prev) => {
        if (prev.has(key) === on) return prev;
        const next = new Set(prev);
        if (on) next.add(key);
        else next.delete(key);
        try {
          localStorage.setItem(storageKey, JSON.stringify([...next]));
        } catch {
          /* storage unavailable */
        }
        return next;
      }),
    [storageKey],
  );
  return [useMemo(() => set, [set]), toggle];
}
