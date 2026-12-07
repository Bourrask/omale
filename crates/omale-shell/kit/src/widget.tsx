// Lets one page combine several modules while each widget still talks only
// to its own module's API. Kept to react + the core because `./remote`
// re-exports it into every remote bundle.
import { createElement, useMemo, type ReactNode } from "react";
import { ShellProvider, useOptionalShell } from "./context";
import { bindShellContext, defaultShellBase } from "./base";
import { readShellConfig } from "./config";
import { findWidget } from "./manifest";
import { Boundary, ErrorBlock, useRemoteLoad } from "./remote";
import type { Manifest, ShellBase, ShellContext } from "./types";

export interface RemoteWidgetProps<P extends object = Record<string, never>> {
  module: string;
  /** As declared in `Module::widgets`. */
  name: string;
  props?: P;
  /** Default: `shell.manifest`, else the enclosing shell context's. */
  manifest?: Manifest | null;
  /** Default: the enclosing shell context, else `defaultShellBase()`. */
  shell?: ShellBase;
  /** `"hide"` (default) renders nothing; `"render"` passes `locked: true` and
   *  the module shows its own teaser; any other node renders in its place. */
  whenLocked?: "hide" | "render" | ReactNode;
  /** Rendered when the module is not composed or lists no such widget.
   *  Default: nothing, so a composite page simply leaves it out. */
  absent?: ReactNode;
  loading?: ReactNode;
}

function useWidgetItem({
  manifest,
  shell,
  enclosing,
  module,
  name,
}: {
  manifest: Manifest | null | undefined;
  shell: ShellBase | undefined;
  enclosing: ShellContext | null;
  module: string;
  name: string;
}) {
  const doc = manifest !== undefined ? manifest : (shell?.manifest ?? enclosing?.manifest);
  const item = useMemo(
    () => (doc ? findWidget(doc, readShellConfig(), module, name) : undefined),
    [doc, module, name],
  );
  return { doc, item };
}

function useWidgetContext(
  shell: ShellBase | undefined,
  enclosing: ShellContext | null,
  item: { moduleId: string; mount: string } | undefined,
): ShellContext | null {
  const base: ShellBase = useMemo(
    () => shell ?? (enclosing ? { ...enclosing } : defaultShellBase()),
    [shell, enclosing],
  );
  const here = typeof location !== "undefined" ? location.pathname : "/";
  const path = enclosing?.path ?? here;
  const basePath = enclosing?.basePath ?? here;
  return useMemo<ShellContext | null>(
    () =>
      item
        ? bindShellContext(base, { moduleId: item.moduleId, mount: item.mount, path, basePath, rest: "", params: {} })
        : null,
    [base, item, path, basePath],
  );
}

/** The widget's shell context is bound to its own module: its `fetch`
 *  never hits the embedding page's module. A remote that lists the widget
 *  but does not export it renders an error block (class `error-block`). */
export function RemoteWidget<P extends object = Record<string, never>>({
  module,
  name,
  props,
  manifest,
  shell,
  whenLocked = "hide",
  absent,
  loading,
}: RemoteWidgetProps<P>) {
  const enclosing = useOptionalShell();
  const { doc, item } = useWidgetItem({ manifest, shell, enclosing, module, name });
  const ctx = useWidgetContext(shell, enclosing, item);

  if (doc === undefined) {
    return (
      <ErrorBlock
        title={`${module}/${name}: no manifest`}
        detail="pass `manifest`, or give the shell base one (useShellBase({ manifest }))"
      />
    );
  }
  if (doc === null) return <>{loading}</>;
  if (!item || !ctx) return <>{absent}</>;
  if (item.locked && whenLocked !== "render") {
    return <>{whenLocked === "hide" ? null : whenLocked}</>;
  }
  return (
    <LoadedWidget
      module={module}
      name={name}
      url={item.entry}
      props={props}
      ctx={ctx}
      locked={item.locked}
      loading={loading}
    />
  );
}

function LoadedWidget({
  module,
  name,
  url,
  props,
  ctx,
  locked,
  loading,
}: {
  module: string;
  name: string;
  url: string;
  props: object | undefined;
  ctx: ShellContext;
  locked: boolean;
  loading: ReactNode;
}) {
  const load = useRemoteLoad(url);
  if (!load) return <>{loading}</>;
  if (load.status === "error") {
    return <ErrorBlock title={`${module}/${name}: load failed`} detail={`${url}\n${load.error}`} />;
  }
  const Widget = load.remote.widgets?.[name];
  if (!Widget) return <ErrorBlock title={`${module}: no widget ${name}`} detail={url} />;
  return (
    <Boundary key={`${url} ${name}`} label={`${module}/${name}`}>
      <ShellProvider value={ctx}>{createElement(Widget, { ...(props ?? {}), shell: ctx, locked })}</ShellProvider>
    </Boundary>
  );
}
