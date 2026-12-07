// Boot remotes and the neutral signals they listen to on the page bus. No
// module imports a vendor SDK to report something: instrumentation is a
// composed module like any other. Consent is carried, not enforced; each
// instrumentation decides what it may do without it. State lives on
// `globalThis` because every remote bundles its own copy of the kit.
import { globalBus } from "./bus";
import { matchPath, navItems } from "./manifest";
import type { EventBus, Manifest, ManifestModule, Remote, ShellConfig } from "./types";

export const ROUTE_CHANGED = "route-changed";
export const IDENTIFY = "identify";
export const TRACK = "track";
export const CONSENT_CHANGED = "consent-changed";

export type Consent = "granted" | "denied" | "unknown";

/** `route` is the nav entry owning `path` (`"/ui/plans"` for
 *  `/ui/plans/42`), low-cardinality and safe to group by; `null` outside any
 *  module page. */
export interface RouteInfo {
  path: string;
  route: string | null;
}

/** `subject` is `null` when signed out. */
export interface Identity {
  subject: string | null;
  operator: boolean;
  org: string | null;
}

export interface TrackEvent {
  name: string;
  properties: Record<string, string | number | boolean | null>;
}

export interface ConsentChange {
  category: string;
  value: Consent;
}

export interface BootContext {
  moduleId: string;
  /** `"/<module-id>"`, or `"/"` when mounted at root. */
  mount: string;
  listener: "app" | "operator";
  events: EventBus;
  /** The latest values emitted, for a boot that starts after them. */
  route(): RouteInfo | null;
  identity(): Identity | null;
  /** `"unknown"` until recorded. */
  consent(category: string): Consent;
  /** Registers a handle product code may ask for with `instrument(name)`. */
  provide(name: string, handle: unknown): void;
}

export type BootFn = (ctx: BootContext) => void | Promise<void>;

interface State {
  route: RouteInfo | null;
  identity: Identity | null;
  consent: Map<string, Consent>;
  started: Set<string>;
  handles: Map<string, unknown>;
  wired: boolean;
}

function state(): State {
  const g = globalThis as unknown as Record<symbol, State | undefined>;
  const key = Symbol.for("omale.shell-kit.instrument");
  return (g[key] ??= {
    route: null,
    identity: null,
    consent: new Map(),
    started: new Set(),
    handles: new Map(),
    wired: false,
  });
}

function remember(events: EventBus) {
  const s = state();
  if (s.wired) return;
  s.wired = true;
  events.on(ROUTE_CHANGED, (d) => (s.route = d as RouteInfo));
  events.on(IDENTIFY, (d) => (s.identity = d as Identity));
  events.on(CONSENT_CHANGED, (d) => {
    const { category, value } = d as ConsentChange;
    s.consent.set(category, value);
  });
}

function owningRoute(manifest: Manifest, path: string): string | null {
  const items = navItems(manifest, { title: "", remoteOverrides: {}, listener: "app" });
  return matchPath(items, path)?.path ?? null;
}

const sameRoute = (a: RouteInfo | null, b: RouteInfo) => a?.path === b.path && a?.route === b.route;
const sameIdentity = (a: Identity | null, b: Identity) =>
  a?.subject === b.subject && a?.operator === b.operator && a?.org === b.org;

/** A no-op when unchanged. */
export function emitRoute(path: string, manifest: Manifest | null, events: EventBus = globalBus()) {
  remember(events);
  const info: RouteInfo = { path, route: manifest ? owningRoute(manifest, path) : null };
  if (!sameRoute(state().route, info)) events.emit(ROUTE_CHANGED, info);
}

/** A no-op when unchanged. */
export function emitIdentity(identity: Identity, events: EventBus = globalBus()) {
  remember(events);
  if (!sameIdentity(state().identity, identity)) events.emit(IDENTIFY, identity);
}

/** For the product's consent UI; emits only when the value changes. */
export function setConsent(category: string, value: Consent, events: EventBus = globalBus()) {
  remember(events);
  if (consent(category) !== value) events.emit(CONSENT_CHANGED, { category, value } satisfies ConsentChange);
}

/** `"unknown"` until the product sets it. */
export function consent(category: string): Consent {
  return state().consent.get(category) ?? "unknown";
}

const EVENT_NAME = /^[a-z][a-z0-9_]{0,63}$/;

/** A no-op when no instrumentation is composed. `name` must be snake_case;
 *  non-scalar properties are dropped. Never put personal data in properties.
 *  Returns whether the event was emitted. */
export function track(
  name: string,
  properties: Record<string, unknown> = {},
  events: EventBus = globalBus(),
): boolean {
  if (!EVENT_NAME.test(name)) {
    console.warn(`track: '${name}' is not a snake_case event name — dropped`);
    return false;
  }
  const props: TrackEvent["properties"] = {};
  for (const [k, v] of Object.entries(properties)) {
    if (v === null || ["string", "number", "boolean"].includes(typeof v)) {
      props[k] = v as string | number | boolean | null;
    }
  }
  events.emit(TRACK, { name, properties: props } satisfies TrackEvent);
  return true;
}

/** `null` when that instrumentation is not composed; product code stands
 *  down. Vendor handles are for product code only; neutral modules use
 *  `track`. */
export function instrument<T>(name: string): T | null {
  return (state().handles.get(name) as T | undefined) ?? null;
}

export function bootModules(manifest: Manifest): ManifestModule[] {
  return manifest.modules.filter((m) => m.ui?.boot && m.ui.state === "enabled");
}

/** Boots each module at most once per page, however often it is called (a
 *  manifest refetch, StrictMode). A failing boot is logged and never breaks
 *  the shell. */
export async function startBootRemotes(
  manifest: Manifest,
  load: (url: string) => Promise<Remote>,
  config: Pick<ShellConfig, "remoteOverrides" | "listener">,
  events: EventBus = globalBus(),
): Promise<void> {
  remember(events);
  const s = state();
  await Promise.all(
    bootModules(manifest).map(async (m) => {
      if (s.started.has(m.id)) return;
      s.started.add(m.id);
      try {
        const remote = await load(config.remoteOverrides[m.id] ?? m.ui!.entry);
        if (typeof remote.boot !== "function") {
          throw new Error("the manifest lists it as a boot remote, but it exports no boot()");
        }
        await remote.boot({
          moduleId: m.id,
          mount: m.mount,
          listener: config.listener,
          events,
          route: () => s.route,
          identity: () => s.identity,
          consent: (category) => consent(category),
          provide: (name, handle) => void s.handles.set(name, handle),
        });
      } catch (e) {
        console.error(`omale shell: boot of module '${m.id}' failed`, e);
      }
    }),
  );
}
