import type { Me } from "./types";

/** The stored choice while the caller still belongs to it, else their first
 *  org, else none. */
export function pickOrg(me: Me | null, stored: string | null): string | null {
  const orgs = me?.orgs ?? [];
  if (stored && orgs.some((o) => o.org === stored)) return stored;
  return orgs[0]?.org ?? null;
}

/** `null` when the caller is not signed in. */
export async function fetchMe(f: typeof fetch = fetch): Promise<Me | null> {
  const res = await f("/_omale/me", { credentials: "same-origin" });
  // A visitor gets 200 with `subject: null`, but credentials the
  // authenticator rejects (an expired session, a bad token) get a 401 from
  // the auth chain before the handler runs: signed out all the same.
  if (res.status === 401) return null;
  if (!res.ok) throw new Error(`/_omale/me: HTTP ${res.status}`);
  const me = (await res.json()) as Me | { subject: null };
  return me.subject === null ? null : (me as Me);
}
