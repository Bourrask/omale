import { useCallback, useEffect, useMemo, useRef, useState } from "react";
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
  type ShellConfig,
} from "@omale/shell-kit";
import { usePath } from "./router";
import { useTheme } from "./theme";

type Loaded = { status: "loading" } | { status: "ok"; manifest: Manifest } | { status: "error"; error: string };

export function App({ config }: { config: ShellConfig }) {
  const [loaded, setLoaded] = useState<Loaded>({ status: "loading" });
  const [path, navigate] = usePath();
  const [theme, toggleTheme] = useTheme();
  const shellNavigate = useCallback(
    (to: string, opts?: { replace?: boolean }) => navigate(to, opts?.replace),
    [navigate],
  );
  const { base: shell, me } = useShellBase({ navigate: shellNavigate, theme });

  // A stale org is recovered by reloading /_omale/me (pickOrg then moves to
  // a live org) only once per org; a persistent 403 still shows.
  const meSettled = me.status !== "loading";
  const org = shell.org;
  const meDoc = me.me;
  const reloadMe = me.reload;
  const recovered = useRef<string | null>(null);
  // Entitlements change under the page (a checkout in a remote, a payment
  // made in another tab), so refetch on `entitlement-changed` and on focus.
  const [tick, setTick] = useState(0);
  const events = shell.events;
  useEffect(() => onEntitlementChanged(events, () => setTick((n) => n + 1)), [events]);
  useEffect(() => {
    const onFocus = () => setTick((n) => n + 1);
    addEventListener("focus", onFocus);
    return () => removeEventListener("focus", onFocus);
  }, []);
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

  const manifest = loaded.status === "ok" ? loaded.manifest : null;
  const pageShell = useMemo(() => ({ ...shell, manifest }), [shell, manifest]);
  useBootRemotes(manifest, path);
  const items = useMemo<NavItem[]>(
    () => (manifest ? navItems(manifest, config) : []),
    [manifest, config],
  );

  const matched = matchPath(items, path);
  const top = items.filter((i) => !i.parent);
  const parentPath = matched?.parent ?? matched?.path;
  const subPages = items.filter((i) => i.parent !== undefined && i.parent === parentPath);
  const label = (i: NavItem) => navLabel(i, shell.locale);
  const fallback = items.find((i) => !i.locked);
  const active = matched ?? fallback;

  // Unknown paths land on the first available page; keep the URL honest.
  useEffect(() => {
    if (!matched && fallback) navigate(fallback.path, true);
  }, [matched, fallback, navigate]);

  const mismatches = manifest ? sharedMismatches(manifest) : [];

  return (
    <>
      {mismatches.length > 0 && (
        <div className="version-banner" role="alert">
          <strong>Shared version mismatch</strong>
          {mismatches.map(([name, own, pinned]) => (
            <span key={name}>
              {name}: shell {own}, manifest {pinned}
            </span>
          ))}
        </div>
      )}
      <header className="shell-header">
        <span className="shell-title">{config.title}</span>
        <nav className="shell-nav">
          {top.map((item) =>
            item.locked ? (
              <span key={item.path} className="nav-item locked" aria-disabled="true" title="Locked">
                <LockIcon />
                {label(item)}
              </span>
            ) : (
              <a
                key={item.path}
                href={item.path}
                className={item.path === parentPath ? "nav-item active" : "nav-item"}
                aria-current={item.path === parentPath ? "page" : undefined}
                onClick={(e) => {
                  if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
                  e.preventDefault();
                  navigate(item.path);
                }}
              >
                {label(item)}
              </a>
            ),
          )}
        </nav>
        {me.me && me.me.orgs.length > 1 && (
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
        )}
        <button type="button" className="theme-toggle" onClick={toggleTheme}>
          {theme === "dark" ? "Light" : "Dark"}
        </button>
      </header>
      {subPages.length > 0 && (
        <nav className="shell-subnav" aria-label="Pages">
          {subPages.map((item) => (
            <a
              key={item.path}
              href={item.path}
              className={[
                "nav-item",
                item === matched ? "active" : "",
                item.locked ? "locked" : "",
              ].join(" ")}
              aria-current={item === matched ? "page" : undefined}
              onClick={(e) => {
                if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
                e.preventDefault();
                navigate(item.path);
              }}
            >
              {item.locked && <LockIcon />}
              {label(item)}
            </a>
          ))}
        </nav>
      )}
      <main className="shell-main">
        {(loaded.status === "loading" || me.status === "loading") && <p className="muted">Loading</p>}
        {loaded.status === "error" && <ErrorBlock title="manifest.json" detail={loaded.error} />}
        {manifest && !active && <p className="muted">No pages</p>}
        {active && active.locked && (
          <div className="locked-block">
            <LockIcon />
            {active.label}: locked
          </div>
        )}
        {active && !active.locked && me.status !== "loading" && (
          <RemotePage
            moduleId={active.moduleId}
            mount={active.mount}
            url={active.entry}
            path={active.path}
            location={path}
            shell={pageShell}
          />
        )}
      </main>
    </>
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
