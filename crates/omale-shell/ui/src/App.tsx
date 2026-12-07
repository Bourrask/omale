import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import {
  ErrorBlock,
  RemotePage,
  fetchManifestFor,
  isStaleOrg,
  matchPath,
  navItems,
  navLabel,
  onEntitlementChanged,
  sharedMismatches,
  useBootRemotes,
  useShellBase,
  type Manifest,
  type NavItem,
  type ShellBase,
  type ShellConfig,
} from "@omale/shell-kit";
import { usePath } from "./router";
import { useTheme } from "./theme";
import { NavIcon } from "./NavIcon";

type Loaded = { status: "loading" } | { status: "ok"; manifest: Manifest } | { status: "error"; error: string };
type Navigate = (to: string, replace?: boolean) => void;
type Me = ReturnType<typeof useShellBase>["me"];

// Entitlements change under the page (a checkout in a remote, a payment
// made in another tab), so refetch on `entitlement-changed` and on focus.
function useRefetchTick(events: ShellBase["events"]): number {
  const [tick, setTick] = useState(0);
  useEffect(() => onEntitlementChanged(events, () => setTick((n) => n + 1)), [events]);
  useEffect(() => {
    const onFocus = () => setTick((n) => n + 1);
    addEventListener("focus", onFocus);
    return () => removeEventListener("focus", onFocus);
  }, []);
  return tick;
}

function useManifest(shell: ShellBase, me: Me): Loaded {
  const [loaded, setLoaded] = useState<Loaded>({ status: "loading" });
  // A stale org is recovered by reloading /_omale/me (pickOrg then moves to
  // a live org) only once per org; a persistent 403 still shows.
  const meSettled = me.status !== "loading";
  const org = shell.org;
  const meDoc = me.me;
  const reloadMe = me.reload;
  const recovered = useRef<string | null>(null);
  const tick = useRefetchTick(shell.events);
  useEffect(() => {
    if (!meSettled) return;
    let live = true;
    fetchManifestFor(org).then(
      // The manifest rides the shell context: a no-op refetch must keep
      // the same object or every remote re-renders.
      (manifest) =>
        live &&
        setLoaded((prev) =>
          prev.status === "ok" && JSON.stringify(prev.manifest) === JSON.stringify(manifest)
            ? prev
            : { status: "ok", manifest },
        ),
      (e: unknown) => {
        if (!live) return;
        if (isStaleOrg(e, org) && recovered.current !== org) {
          recovered.current = org;
          setLoaded({ status: "loading" });
          reloadMe();
          return;
        }
        setLoaded({ status: "error", error: String(e) });
      },
    );
    return () => {
      live = false;
    };
  }, [meSettled, org, meDoc, reloadMe, tick]);
  return loaded;
}

/** Leaves modified and non-primary clicks to the browser. */
function navClick(navigate: Navigate, to: string) {
  return (e: MouseEvent) => {
    if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    e.preventDefault();
    navigate(to);
  };
}

export function App({ config }: { config: ShellConfig }) {
  const [path, navigate] = usePath();
  const [theme, toggleTheme] = useTheme();
  const shellNavigate = useCallback(
    (to: string, opts?: { replace?: boolean }) => navigate(to, opts?.replace),
    [navigate],
  );
  const { base: shell, me } = useShellBase({ navigate: shellNavigate, theme });
  const loaded = useManifest(shell, me);

  const manifest = loaded.status === "ok" ? loaded.manifest : null;
  const pageShell = useMemo(() => ({ ...shell, manifest }), [shell, manifest]);
  useBootRemotes(manifest, path);
  const items = useMemo<NavItem[]>(
    () => (manifest ? navItems(manifest, config) : []),
    [manifest, config],
  );

  const matched = matchPath(items, path);
  const parentPath = matched?.parent ?? matched?.path;
  const label = (i: NavItem) => navLabel(i, shell.locale);
  const fallback = items.find((i) => !i.locked);

  // Unknown paths land on the first available page; replace the URL to match.
  useEffect(() => {
    if (!matched && fallback) navigate(fallback.path, true);
  }, [matched, fallback, navigate]);

  return (
    <>
      {manifest && <VersionBanner manifest={manifest} />}
      <header className="shell-header">
        <span className="shell-title">{config.title}</span>
        <TopNav items={items} parentPath={parentPath} label={label} navigate={navigate} />
        <OrgSelect shell={shell} me={me} />
        <button type="button" className="theme-toggle" onClick={toggleTheme}>
          {theme === "dark" ? "Light" : "Dark"}
        </button>
      </header>
      <SubNav items={items} parentPath={parentPath} matched={matched} label={label} navigate={navigate} />
      <main className="shell-main">
        <MainContent
          loaded={loaded}
          meLoading={me.status === "loading"}
          active={matched ?? fallback}
          path={path}
          pageShell={pageShell}
        />
      </main>
    </>
  );
}

function VersionBanner({ manifest }: { manifest: Manifest }) {
  const mismatches = sharedMismatches(manifest);
  if (mismatches.length === 0) return null;
  return (
    <div className="version-banner" role="alert">
      <strong>Shared version mismatch</strong>
      {mismatches.map(([name, own, pinned]) => (
        <span key={name}>
          {name}: shell {own}, manifest {pinned}
        </span>
      ))}
    </div>
  );
}

interface NavProps {
  items: NavItem[];
  parentPath: string | undefined;
  label: (i: NavItem) => string;
  navigate: Navigate;
}

function TopNav({ items, parentPath, label, navigate }: NavProps) {
  return (
    <nav className="shell-nav">
      {items
        .filter((i) => !i.parent)
        .map((item) =>
          item.locked ? (
            <span key={item.path} className="nav-item locked" aria-disabled="true" title="Locked">
              <NavIcon name={item.icon} />
              {label(item)}
              <LockIcon />
            </span>
          ) : (
            <a
              key={item.path}
              href={item.path}
              className={item.path === parentPath ? "nav-item active" : "nav-item"}
              aria-current={item.path === parentPath ? "page" : undefined}
              onClick={navClick(navigate, item.path)}
            >
              <NavIcon name={item.icon} />
              {label(item)}
            </a>
          ),
        )}
    </nav>
  );
}

function SubNav({ items, parentPath, matched, label, navigate }: NavProps & { matched: NavItem | undefined }) {
  const subPages = items.filter((i) => i.parent !== undefined && i.parent === parentPath);
  if (subPages.length === 0) return null;
  return (
    <nav className="shell-subnav" aria-label="Pages">
      {subPages.map((item) => (
        <a
          key={item.path}
          href={item.path}
          className={["nav-item", item === matched ? "active" : "", item.locked ? "locked" : ""].join(" ")}
          aria-current={item === matched ? "page" : undefined}
          onClick={navClick(navigate, item.path)}
        >
          {item.icon && <NavIcon name={item.icon} />}
          {label(item)}
          {item.locked && <LockIcon />}
        </a>
      ))}
    </nav>
  );
}

function OrgSelect({ shell, me }: { shell: ShellBase; me: Me }) {
  if (!me.me || me.me.orgs.length <= 1) return null;
  return (
    <select
      className="org-select"
      aria-label="Organization"
      value={shell.org ?? ""}
      onChange={(e) => shell.setOrg(e.target.value)}
    >
      {me.me.orgs.map((o) => (
        <option key={o.org} value={o.org}>
          {o.org}
        </option>
      ))}
    </select>
  );
}

function MainContent({
  loaded,
  meLoading,
  active,
  path,
  pageShell,
}: {
  loaded: Loaded;
  meLoading: boolean;
  active: NavItem | undefined;
  path: string;
  pageShell: ShellBase;
}) {
  return (
    <>
      {(loaded.status === "loading" || meLoading) && <p className="muted">Loading</p>}
      {loaded.status === "error" && <ErrorBlock title="manifest.json" detail={loaded.error} />}
      {loaded.status === "ok" && !active && <p className="muted">No pages</p>}
      {active && <ActivePage active={active} meLoading={meLoading} path={path} pageShell={pageShell} />}
    </>
  );
}

function ActivePage({
  active,
  meLoading,
  path,
  pageShell,
}: {
  active: NavItem;
  meLoading: boolean;
  path: string;
  pageShell: ShellBase;
}) {
  if (active.locked) {
    return (
      <div className="locked-block">
        <LockIcon />
        {active.label}: locked
      </div>
    );
  }
  if (meLoading) return null;
  return (
    <RemotePage
      moduleId={active.moduleId}
      mount={active.mount}
      url={active.entry}
      path={active.path}
      location={path}
      shell={pageShell}
    />
  );
}

function LockIcon() {
  return (
    <svg className="lock-icon" viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
      <path
        fill="currentColor"
        d="M4 7V5a4 4 0 1 1 8 0v2h.5A1.5 1.5 0 0 1 14 8.5v5a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 13.5v-5A1.5 1.5 0 0 1 3.5 7H4Zm1.5 0h5V5a2.5 2.5 0 0 0-5 0v2Z"
      />
    </svg>
  );
}
