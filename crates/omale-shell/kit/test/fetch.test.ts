import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { ShellHttpError, apiUrl, createShellFetch, createShellJson } from "../src/fetch.ts";

describe("apiUrl", () => {
  it("prefixes the module mount, optionally the org", () => {
    assert.equal(apiUrl("/plans", "/items"), "/plans/items");
    assert.equal(apiUrl("/plans", "items"), "/plans/items");
    assert.equal(apiUrl("/plans", "/items", { org: true, currentOrg: "acme co" }), "/plans/orgs/acme%20co/items");
    assert.equal(apiUrl("/plans", "/items", { org: "globex", currentOrg: "acme" }), "/plans/orgs/globex/items");
    assert.equal(apiUrl("/", "/x"), "/x");
    assert.equal(apiUrl("/plans", "/manifest.json", { absolute: true }), "/manifest.json");
  });

  it("refuses org: true without a current org", () => {
    assert.throws(() => apiUrl("/plans", "/items", { org: true, currentOrg: null }), /no current org/);
  });
});

describe("createShellFetch", () => {
  const recorder = (status: number, body = "") => {
    const calls: { url: string; init: RequestInit }[] = [];
    const f = (async (url: string, init: RequestInit) => {
      calls.push({ url, init });
      return new Response(body === "" ? null : body, { status });
    }) as unknown as typeof fetch;
    return { calls, f };
  };

  it("builds the URL, sends same-origin credentials and JSON bodies", async () => {
    const { calls, f } = recorder(200, "{}");
    const shellFetch = createShellFetch({ mount: "/plans", currentOrg: () => "acme", onUnauthorized: () => {}, fetch: f });
    await shellFetch("/items", { method: "POST", org: true, jsonBody: { a: 1 } });
    assert.equal(calls[0]!.url, "/plans/orgs/acme/items");
    assert.equal(calls[0]!.init.credentials, "same-origin");
    assert.equal(calls[0]!.init.body, '{"a":1}');
    assert.equal(new Headers(calls[0]!.init.headers).get("content-type"), "application/json");
    assert.equal("org" in calls[0]!.init, false, "kit options never reach fetch");
  });

  it("reports 401 to the shell and still returns the response", async () => {
    const { f } = recorder(401);
    let unauthorized = 0;
    const shellFetch = createShellFetch({ mount: "/plans", currentOrg: () => null, onUnauthorized: () => unauthorized++, fetch: f });
    const res = await shellFetch("/items");
    assert.equal(res.status, 401);
    assert.equal(unauthorized, 1);
  });

  it("json: parsed body, or ShellHttpError with the server message", async () => {
    const ok = recorder(200, '[{"id":1}]');
    const json = createShellJson(createShellFetch({ mount: "/p", currentOrg: () => null, onUnauthorized: () => {}, fetch: ok.f }));
    assert.deepEqual(await json("/x"), [{ id: 1 }]);

    const empty = recorder(204);
    const json204 = createShellJson(createShellFetch({ mount: "/p", currentOrg: () => null, onUnauthorized: () => {}, fetch: empty.f }));
    assert.equal(await json204("/x"), undefined);

    const bad = recorder(403, '{"error":"forbidden"}');
    const jsonBad = createShellJson(createShellFetch({ mount: "/p", currentOrg: () => null, onUnauthorized: () => {}, fetch: bad.f }));
    await assert.rejects(jsonBad("/x"), (e: unknown) => e instanceof ShellHttpError && e.status === 403 && e.message === "forbidden");
  });
});
