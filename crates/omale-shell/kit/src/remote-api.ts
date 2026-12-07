// What a module's UI remote imports. Depends on `react` only (resolved by the
// shell's import map), never react-dom: every remote bundling its own copy
// stays small. The shared state lives on `globalThis`, where every copy
// reaches the shell's.
export { ShellProvider, useOptionalShell, usePageTitle, useShell, useShellEvent } from "./context";
export { ENTITLEMENT_CHANGED, ORG_CHANGED, PAGE_TITLE, globalBus } from "./bus";
export type { PageTitle } from "./bus";
export { ShellHttpError } from "./fetch";
export { isWired } from "./manifest";
export { matchRoute } from "./routes";
export { CONSENT_CHANGED, IDENTIFY, ROUTE_CHANGED, TRACK, consent, instrument, setConsent, track } from "./instrument";
export type { BootContext, BootFn, Consent, ConsentChange, Identity, RouteInfo, TrackEvent } from "./instrument";
export { RemoteWidget } from "./widget";
export type { RemoteWidgetProps } from "./widget";
export type {
  EventBus,
  EventHandler,
  Manifest,
  Me,
  MeOrg,
  Remote,
  RemoteProps,
  ShellContext,
  ShellFetchInit,
  WidgetProps,
} from "./types";
import type { Remote } from "./types";

/** Only there for type inference. */
export function defineRemote<R extends Partial<Remote>>(remote: R): R {
  return remote;
}
