import { useCallback, useEffect, useState } from "react";

export const API = "/_debug/api";
export const POLL_MS = 3000;

export function useApi(path, live) {
  const [state, setState] = useState({ data: null, error: null });
  const [tick, setTick] = useState(0);
  const refetch = useCallback(() => setTick((t) => t + 1), []);
  useEffect(() => {
    let gone = false;
    fetch(API + path)
      .then((r) => (r.ok ? r.json() : Promise.reject(new Error(`${r.status} from ${path}`))))
      .then((data) => !gone && setState({ data, error: null }))
      .catch((error) => !gone && setState((s) => ({ data: s.data, error })));
    return () => { gone = true; };
  }, [path, tick]);
  useEffect(() => {
    if (!live) return;
    const id = setInterval(() => setTick((t) => t + 1), POLL_MS);
    return () => clearInterval(id);
  }, [live]);
  return { ...state, refetch };
}

export function useHashRoute() {
  // "#/inject?module=todos&subject=…" → { id: "inject", params }
  const read = () => {
    const raw = location.hash.replace(/^#\/?/, "") || "overview";
    const [id, qs] = raw.split("?");
    return { id, params: new URLSearchParams(qs || "") };
  };
  const [route, setRoute] = useState(read);
  useEffect(() => {
    const onHash = () => setRoute(read());
    window.addEventListener("hashchange", onHash);
    return () => window.removeEventListener("hashchange", onHash);
  }, []);
  return [route, (r) => (location.hash = "#/" + r)];
}
