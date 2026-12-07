import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { fetchMe, pickOrg } from "../src/org.ts";
import type { Me } from "../src/types.ts";

describe("pickOrg", () => {
  const me: Me = {
    subject: "alice",
    operator: false,
    orgs: [
      { org: "acme", role: "owner" },
      { org: "globex", role: "member" },
    ],
  };

  it("stored choice while still a member, else the first org", () => {
    assert.equal(pickOrg(me, "globex"), "globex");
    assert.equal(pickOrg(me, "initech"), "acme");
    assert.equal(pickOrg(me, null), "acme");
    assert.equal(pickOrg({ ...me, orgs: [] }, "acme"), null);
    assert.equal(pickOrg(null, "acme"), null);
  });
});

describe("fetchMe", () => {
  const answering = (status: number, body: unknown) => (async () =>
    new Response(JSON.stringify(body), { status })) as unknown as typeof fetch;

  it("reads a visitor (subject null, a 200) as nobody", async () => {
    assert.equal(await fetchMe(answering(200, { subject: null, operator: false, orgs: [] })), null);
  });

  it("reads a 401 (rejected credentials) as nobody too", async () => {
    assert.equal(await fetchMe(answering(401, { error: "unauthorized" })), null);
  });

  it("returns a signed-in caller", async () => {
    const me = { subject: "ada", operator: false, orgs: [{ org: "o1", role: "owner" }] };
    assert.deepEqual(await fetchMe(answering(200, me)), me);
  });
});
