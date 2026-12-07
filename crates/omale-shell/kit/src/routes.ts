export interface RouteMatch {
  /** The winning `routes` key, e.g. `"/ui/plans"` or `"/ui/plans/:id"`. */
  key: string;
  params: Record<string, string>;
  /** What the key did not consume: `""` or `"/42/edit"`. */
  rest: string;
}

const segments = (p: string) => p.split("/").filter((s) => s !== "");

/** Each key owns itself and everything below it; `:name` matches any one
 *  segment. The key consuming the most segments wins, then the one with more
 *  literal segments: an exact key beats a prefix owner and
 *  `/ui/plans/new` beats `/ui/plans/:id`. */
export function matchRoute(keys: Iterable<string>, location: string): RouteMatch | undefined {
  const loc = segments(location);
  let best: (RouteMatch & { len: number; literals: number }) | undefined;
  for (const key of keys) {
    const ks = segments(key);
    const hit = matchSegments(ks, loc);
    if (!hit) continue;
    const { params, literals } = hit;
    if (!best || ks.length > best.len || (ks.length === best.len && literals > best.literals)) {
      const rest = loc.slice(ks.length);
      best = { key, params, rest: rest.length ? `/${rest.join("/")}` : "", len: ks.length, literals };
    }
  }
  if (!best) return undefined;
  const { key, params, rest } = best;
  return { key, params, rest };
}

function matchSegments(
  ks: string[],
  loc: string[],
): { params: Record<string, string>; literals: number } | undefined {
  if (ks.length > loc.length) return undefined;
  const params: Record<string, string> = {};
  let literals = 0;
  for (let i = 0; i < ks.length; i++) {
    const k = ks[i]!;
    const l = loc[i]!;
    if (k.startsWith(":")) params[k.slice(1)] = decodeSegment(l);
    else if (k === l) literals++;
    else return undefined;
  }
  return { params, literals };
}

function decodeSegment(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

/** Absolute paths pass through; anything else is relative to `basePath`. */
export function resolvePath(basePath: string, to: string): string {
  if (to.startsWith("/")) return to;
  return `${basePath.replace(/\/$/, "")}/${to}`;
}
