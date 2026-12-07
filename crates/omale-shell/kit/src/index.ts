// What every shell needs whatever its chrome: a product can replace the
// framework shell without reimplementing the remote contract. Remotes import
// the lighter `@omale/shell-kit/remote` instead.
export {
  fetchManifest,
  fetchManifestFor,
  fetchManifestIn,
  findWidget,
  isStaleOrg,
  isWired,
  matchPath,
  navItems,
  widgetItems,
} from "./manifest";
export { sharedMismatches } from "./shared";
export { applyDocumentLang, readShellConfig, shellConfig } from "./config";
export {
  ENTITLEMENT_CHANGED,
  ENTITLEMENT_REFETCH_DELAYS,
  ORG_CHANGED,
  PAGE_TITLE,
  createEventBus,
  globalBus,
  onEntitlementChanged,
  scheduleAt,
} from "./bus";
export type { PageTitle, Schedule } from "./bus";
export { matchRoute, resolvePath } from "./routes";
export type { RouteMatch } from "./routes";
export { ShellHttpError, apiUrl } from "./fetch";
export { fetchMe, pickOrg } from "./org";
export { normalizeRemote } from "./remotes";
export { bindShellContext } from "./base";
export type { ContextPlace } from "./base";
export {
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
} from "./instrument";
export type { BootContext, BootFn, Consent, ConsentChange, Identity, RouteInfo, TrackEvent } from "./instrument";
export {
  BADGE_REFRESH_MS,
  DEFAULT_SECTIONS,
  MODULE_GROUP_PREFIX,
  FALLBACK_SECTION,
  badgeTotal,
  badgeUrls,
  fetchBadges,
  navLabel,
  navPages,
  navTree,
  parseBadge,
  sectionLabel,
} from "./nav";
export type { Localized, NavLayout, NavNode, NavPage, NavSectionModel } from "./nav";
export { useNavBadges, useStoredSet } from "./nav-hooks";
export { ErrorBlock, RemotePage, loadRemote, resolvePage } from "./remote";
export type { RemotePageProps } from "./remote";
export { RemoteWidget } from "./widget";
export type { RemoteWidgetProps } from "./widget";
export { defaultShellBase, useBootRemotes, useCurrentOrg, useIdentitySignal, useMe, useShellBase } from "./shell";
export type { MeState, ShellBaseOptions } from "./shell";
export { ShellProvider, shellReactContext, useOptionalShell, usePageTitle, useShell, useShellEvent } from "./context";
export type {
  EventBus,
  EventHandler,
  Manifest,
  ManifestModule,
  ManifestNav,
  ManifestUi,
  ManifestWidget,
  NavBadge,
  Me,
  MeOrg,
  NavItem,
  Remote,
  RemoteProps,
  ShellBase,
  ShellConfig,
  ShellContext,
  ShellFetchInit,
  WidgetItem,
  WidgetProps,
} from "./types";
