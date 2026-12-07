// Modules only suggest where their pages go; the product orders the nav
// (`NavLayout`), since only it knows which modules it composes. Kept free of
// React: any shell, whatever its UI library, can render from it.
import type { Manifest, ManifestNav, NavBadge, ShellConfig } from "./types";

/** Keyed by lowercase language tag, `en` the fallback. */
export type Localized = Record<string, string>;

/** In default order. A module may name any kebab-case section id; unknown
 *  ones sort after these (`settings` stays last) and title-case their id. */
export const DEFAULT_SECTIONS: readonly { id: string; label: Localized }[] = [
  { id: "product", label: { en: "Product", fr: "Produit" } },
  { id: "billing", label: { en: "Billing", fr: "Facturation" } },
  { id: "operations", label: { en: "Operations", fr: "Exploitation" } },
  { id: "other", label: { en: "Other", fr: "Autres" } },
  { id: "settings", label: { en: "Settings", fr: "Paramètres" } },
];

export const FALLBACK_SECTION = "other";

/** Module ids and entry paths are both accepted where "key" is written (a
 *  path wins). */
export interface NavLayout {
  /** Listed sections come first, the rest follow in default order. */
  sections?: { id: string; label?: Localized }[];
  /** key → section id, overriding the module's default section. */
  place?: Record<string, string>;
  /** Within a section, listed keys come first, the rest in manifest order. */
  order?: string[];
  /** Default `other`. */
  fallback?: string;
  /** The pages stay routable. */
  hide?: string[];
  /** Used when a module's several top-level entries in one section become
   *  one group (default: the title-cased module id, its first page's icon). */
  modules?: Record<string, { label?: Localized; icon?: string }>;
  /** Module ids whose several entries stay flat links. */
  flat?: string[];
}

/** Prefixes the `path` of a group made from a module's several entries. */
export const MODULE_GROUP_PREFIX = "module:";

/** A link, or with `children` a group of pages. */
export interface NavNode {
  moduleId: string;
  mount: string;
  entry: string;
  path: string;
  label: string;
  labels: Localized;
  icon: string | null;
  badge: string | null;
  locked: boolean;
  feature: string | null;
  children: NavNode[];
}

export interface NavSectionModel {
  id: string;
  /** The layout's label; `sectionLabel` resolves the fallbacks. */
  label: Localized | null;
  nodes: NavNode[];
}

/** `labels[tag]`, then `labels[language]`, then the default `label`. */
export function navLabel(item: { label: string; labels?: Localized | null }, locale: string): string {
  const tag = locale.toLowerCase();
  const labels = item.labels ?? {};
  return labels[tag] ?? labels[tag.split("-")[0]!] ?? item.label;
}

function titleCase(id: string): string {
  const words = id.replace(/-/g, " ");
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/** The layout's label, else the kit default's, else the title-cased id. */
export function sectionLabel(section: Pick<NavSectionModel, "id" | "label">, locale: string): string {
  const fallback = DEFAULT_SECTIONS.find((s) => s.id === section.id)?.label;
  for (const labels of [section.label, fallback]) {
    if (!labels) continue;
    const got = navLabel({ label: "", labels }, locale) || labels.en;
    if (got) return got;
  }
  return titleCase(section.id);
}

function node(
  m: { id: string; mount: string },
  entry: string,
  n: ManifestNav,
  parentLocked: boolean,
): NavNode {
  const locked = parentLocked || n.state === "locked";
  return {
    moduleId: m.id,
    mount: m.mount,
    entry,
    path: n.path,
    label: n.label,
    labels: n.labels ?? {},
    icon: n.icon ?? null,
    badge: n.badge ?? null,
    locked,
    feature: n.feature ?? null,
    children: (n.children ?? []).map((c) => node(m, entry, c, locked)),
  };
}

type Placed = { node: NavNode; section: string; index: number };

function sectionPicker(layout: NavLayout): (moduleId: string, n: ManifestNav) => string {
  const place = layout.place ?? {};
  const fallback = layout.fallback ?? FALLBACK_SECTION;
  return (moduleId, n) => place[n.path] ?? place[moduleId] ?? n.section ?? fallback;
}

function placeNodes(manifest: Manifest, config: Pick<ShellConfig, "remoteOverrides">, layout: NavLayout): Placed[] {
  const hide = new Set(layout.hide ?? []);
  const sectionOf = sectionPicker(layout);
  const placed: Placed[] = [];
  for (const m of manifest.modules) {
    const ui = m.ui;
    if (!ui || hide.has(m.id)) continue;
    const entry = config.remoteOverrides[m.id] ?? ui.entry;
    for (const n of ui.nav) {
      if (hide.has(n.path)) continue;
      placed.push({ node: node(m, entry, n, ui.state === "locked"), section: sectionOf(m.id, n), index: placed.length });
    }
  }
  return placed;
}

function sectionIds(placed: Placed[], listed: NonNullable<NavLayout["sections"]>): string[] {
  const ids = [...new Set(placed.map((p) => p.section))];
  const defaultRank = (id: string) => {
    const i = DEFAULT_SECTIONS.findIndex((s) => s.id === id);
    if (id === "settings") return 1_000_000;
    return i === -1 ? 10_000 : i;
  };
  const sectionRank = (id: string) => {
    const i = listed.findIndex((s) => s.id === id);
    return i === -1 ? 100_000 + defaultRank(id) : i;
  };
  return ids.sort((a, b) => sectionRank(a) - sectionRank(b) || a.localeCompare(b));
}

function nodeRank(order: string[]): (p: Placed) => number {
  const rankIn = (key: string) => {
    const i = order.indexOf(key);
    return i === -1 ? Number.MAX_SAFE_INTEGER : i;
  };
  return (p) => Math.min(rankIn(p.node.path), rankIn(p.node.moduleId));
}

function moduleGroup(first: NavNode, siblings: NavNode[], layout: NavLayout): NavNode {
  const meta = layout.modules?.[first.moduleId];
  return {
    ...first,
    path: `${MODULE_GROUP_PREFIX}${first.moduleId}`,
    label: meta?.label?.en ?? titleCase(first.moduleId),
    labels: meta?.label ?? {},
    icon: meta?.icon ?? first.icon,
    badge: null,
    feature: null,
    locked: siblings.every((s) => s.locked),
    children: [],
  };
}

// A module's several leaf entries in one section collapse into one group
// at its first entry's place.
function grouped(nodes: NavNode[], layout: NavLayout): NavNode[] {
  const flat = new Set(layout.flat ?? []);
  const out: NavNode[] = [];
  const groups = new Map<string, NavNode>();
  for (const n of nodes) {
    const siblings = nodes.filter((o) => o.moduleId === n.moduleId && o.children.length === 0);
    if (n.children.length > 0 || siblings.length < 2 || flat.has(n.moduleId)) {
      out.push(n);
      continue;
    }
    let g = groups.get(n.moduleId);
    if (!g) {
      g = moduleGroup(n, siblings, layout);
      groups.set(n.moduleId, g);
      out.push(g);
    }
    g.children.push(n);
  }
  return out;
}

/** An entry's section is the layout's `place`, else the module's
 *  `section`, else the fallback. Empty sections are dropped. */
export function navTree(
  manifest: Manifest,
  config: Pick<ShellConfig, "remoteOverrides">,
  layout: NavLayout = {},
): NavSectionModel[] {
  const placed = placeNodes(manifest, config, layout);
  const rank = nodeRank(layout.order ?? []);
  const listed = layout.sections ?? [];
  return sectionIds(placed, listed).map((id) => ({
    id,
    label: listed.find((s) => s.id === id)?.label ?? null,
    nodes: grouped(
      placed
        .filter((p) => p.section === id)
        .sort((a, b) => rank(a) - rank(b) || a.index - b.index)
        .map((p) => p.node),
      layout,
    ),
  }));
}

/** One page of the palette: a link, or a page of a group. */
export interface NavPage {
  path: string;
  label: string;
  /** Section label, then the group's label for a group's page. */
  trail: string[];
  icon: string | null;
  locked: boolean;
  moduleId: string;
}

/** In sidebar order. */
export function navPages(
  tree: readonly NavSectionModel[],
  locale: string,
): NavPage[] {
  return tree.flatMap((s) => {
    const section = sectionLabel(s, locale);
    return s.nodes.flatMap((n) => {
      const page = (p: NavNode, trail: string[]): NavPage => ({
        path: p.path,
        label: navLabel(p, locale),
        trail,
        icon: p.icon ?? n.icon,
        locked: p.locked,
        moduleId: p.moduleId,
      });
      if (n.children.length === 0) return [page(n, [section])];
      return n.children.map((c) => page(c, [section, navLabel(n, locale)]));
    });
  });
}

export function badgeUrls(tree: readonly NavSectionModel[]): string[] {
  const urls = new Set<string>();
  const visit = (n: NavNode) => {
    if (n.badge) urls.add(n.badge);
    n.children.forEach(visit);
  };
  tree.forEach((s) => s.nodes.forEach(visit));
  return [...urls];
}

const TONES: readonly NavBadge["tone"][] = ["neutral", "info", "warning", "danger"];

/** `null` when there is nothing to show: a zero count, no count with a
 *  neutral tone, or malformed JSON. */
export function parseBadge(json: unknown): NavBadge | null {
  if (!json || typeof json !== "object") return null;
  const raw = json as { count?: unknown; tone?: unknown };
  const tone = TONES.includes(raw.tone as NavBadge["tone"]) ? (raw.tone as NavBadge["tone"]) : "neutral";
  let count: number | null = null;
  if (typeof raw.count === "number") {
    if (!Number.isInteger(raw.count) || raw.count < 0) return null;
    count = raw.count;
  }
  if (count === 0 || (count === null && tone === "neutral")) return null;
  return { count, tone };
}

/** A failed or non-2xx answer is no badge: badges never break the nav. */
export async function fetchBadges(
  urls: readonly string[],
  fetchImpl: (url: string, init?: RequestInit) => Promise<Response> = (u, i) => fetch(u, i),
): Promise<Record<string, NavBadge>> {
  const out: Record<string, NavBadge> = {};
  await Promise.all(
    [...new Set(urls)].map(async (url) => {
      try {
        const res = await fetchImpl(url, { credentials: "same-origin", headers: { accept: "application/json" } });
        if (!res.ok) return;
        const badge = parseBadge(await res.json());
        if (badge) out[url] = badge;
      } catch {
        /* no badge */
      }
    }),
  );
  return out;
}

/** Counts summed and the loudest tone kept, for a collapsed group. */
export function badgeTotal(badges: readonly (NavBadge | null | undefined)[]): NavBadge | null {
  let any = false;
  let count: number | null = null;
  let tone: NavBadge["tone"] = "neutral";
  for (const b of badges) {
    if (!b) continue;
    any = true;
    if (b.count !== null) count = (count ?? 0) + b.count;
    if (TONES.indexOf(b.tone) > TONES.indexOf(tone)) tone = b.tone;
  }
  return any ? { count, tone } : null;
}

/** Shells also refresh on window focus. */
export const BADGE_REFRESH_MS = 60_000;
