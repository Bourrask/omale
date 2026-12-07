import type { Remote } from "./types";

/** A component becomes the catch-all `page`; an object needs `routes`,
 *  `widgets` or `boot`. Throws otherwise. */
export function normalizeRemote(value: unknown): Remote {
  if (typeof value === "function") {
    return { routes: {}, page: value as Remote["page"] };
  }
  const obj = value as Partial<Remote> | null | undefined;
  const isMap = (v: unknown) => typeof v === "object" && v !== null;
  if (!isMap(obj) || (!isMap(obj!.routes) && !isMap(obj!.widgets) && typeof obj!.boot !== "function")) {
    throw new Error("default export is neither { routes } / { widgets } / { boot } nor a component");
  }
  return { ...obj!, routes: obj!.routes ?? {} } as Remote;
}
