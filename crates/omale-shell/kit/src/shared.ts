import { version as reactVersion } from "react";
import { version as reactDomVersion } from "react-dom";
import type { Manifest } from "./types";

/** `[name, page version, manifest version]` for each mismatch. A bad
 *  import-map pin only fails at runtime; shells show these loudly. */
export function sharedMismatches(manifest: Manifest): [string, string, string][] {
  const own: [string, string][] = [
    ["react", reactVersion],
    ["react-dom", reactDomVersion],
  ];
  return own.flatMap(([name, version]) => {
    const pinned = manifest.shared[name];
    return pinned !== undefined && pinned !== version ? [[name, version, pinned]] : [];
  });
}
