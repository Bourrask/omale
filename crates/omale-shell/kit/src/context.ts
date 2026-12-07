// Remotes usually bundle their own copy of the kit: a module-level
// `createContext()` would give each copy its own context and a remote's
// `useContext` would never see the shell's provider. The context object
// lives on `globalThis` instead, shared by every copy.
import { createContext, createElement, useContext, useEffect, useRef, type Context, type ReactNode } from "react";
import { PAGE_TITLE, globalBus, type PageTitle } from "./bus";
import type { EventHandler, ShellContext } from "./types";

const KEY = Symbol.for("omale.shell-kit.context");

export function shellReactContext(): Context<ShellContext | null> {
  const g = globalThis as unknown as Record<symbol, Context<ShellContext | null> | undefined>;
  return (g[KEY] ??= createContext<ShellContext | null>(null));
}

export function ShellProvider({ value, children }: { value: ShellContext; children?: ReactNode }) {
  return createElement(shellReactContext().Provider, { value }, children);
}

/** Throws outside a shell-rendered remote page; a remote rendered elsewhere
 *  should take the `shell` prop. */
export function useShell(): ShellContext {
  const ctx = useContext(shellReactContext());
  if (!ctx) throw new Error("useShell() outside a shell-rendered remote page");
  return ctx;
}

export function useOptionalShell(): ShellContext | null {
  return useContext(shellReactContext());
}

/** Calls the latest `handler` without resubscribing on every render. */
export function useShellEvent(topic: string, handler: EventHandler): void {
  const ctx = useOptionalShell();
  const bus = ctx?.events ?? globalBus();
  const ref = useRef(handler);
  // Declared before the subscription: it runs first on every commit.
  useEffect(() => {
    ref.current = handler;
  });
  useEffect(() => bus.on(topic, (d) => ref.current(d)), [bus, topic]);
}

/** Names the record this page shows for the shell's breadcrumbs. `title`
 *  is `undefined` while unknown (nothing emitted) and `null` for a record
 *  without a name; `recordPath` defaults to the page's path. */
export function usePageTitle(title: string | null | undefined, recordPath?: string): void {
  const ctx = useOptionalShell();
  const bus = ctx?.events ?? globalBus();
  const path = recordPath ?? ctx?.path ?? (typeof location !== "undefined" ? location.pathname : "");
  useEffect(() => {
    if (title === undefined) return;
    const detail: PageTitle = { path, title };
    bus.emit(PAGE_TITLE, detail);
  }, [bus, path, title]);
}
