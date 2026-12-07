import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { navItems } from "../src/manifest.ts";
import {
  DEFAULT_SECTIONS,
  badgeTotal,
  fetchBadges,
  navLabel,
  navPages,
  navTree,
  parseBadge,
  sectionLabel,
} from "../src/nav.ts";
import type { Manifest } from "../src/types.ts";

const config = { title: "t", remoteOverrides: {}, listener: "operator" as const };

const manifest: Manifest = {
  shared: {},
  modules: [
    {
      id: "desk",
      mount: "/desk",
      ui: {
        entry: "/desk/_ui/op.js",
        state: "enabled",
        nav: [
          {
            label: "Desk",
            path: "/ui/desk",
            state: "enabled",
            labels: { fr: "Bureau" },
            icon: "inbox",
            section: "team",
            children: [
              { label: "Tickets", path: "/ui/desk/tickets", state: "enabled", labels: { fr: "Tickets" }, icon: "users" },
              { label: "Tasks", path: "/ui/desk/tasks", state: "locked", labels: { fr: "Tâches" }, badge: "/desk/b/tasks" },
            ],
          },
        ],
      },
    },
    {
      id: "billing",
      mount: "/billing",
      ui: {
        entry: "/billing/_ui/op.js",
        state: "enabled",
        nav: [
          { label: "Subscriptions", path: "/ui/billing/subscriptions", section: "billing", icon: "repeat" },
          { label: "Quotes", path: "/ui/billing/quotes", section: "billing", badge: "/billing/b/quotes" },
        ],
      },
    },
    // No `Module::nav` metadata at all.
    { id: "monitor", mount: "/monitor", ui: { entry: "/m.js", state: "enabled", nav: [{ label: "Monitoring", path: "/ui/monitor" }] } },
    { id: "vault", mount: "/vault", ui: { entry: "/v.js", state: "locked", nav: [{ label: "Vault", path: "/ui/vault", section: "product", children: [{ label: "Keys", path: "/ui/vault/keys" }] }] } },
    { id: "headless", mount: "/headless", ui: null },
  ],
};

describe("navItems with children", () => {
  it("flattens children after their parent, owning their own path", () => {
    const items = navItems(manifest, config);
    assert.deepEqual(
      items.filter((i) => i.moduleId === "desk").map((i) => [i.path, i.parent ?? null, i.locked]),
      [
        ["/ui/desk", null, false],
        ["/ui/desk/tickets", "/ui/desk", false],
        ["/ui/desk/tasks", "/ui/desk", true],
      ],
    );
    const keys = items.find((i) => i.path === "/ui/vault/keys")!;
    assert.equal(keys.locked, true, "a locked module locks its children");
    assert.equal(keys.entry, "/v.js");
  });
});

describe("navLabel", () => {
  it("picks the exact tag, then the language, then the default", () => {
    const item = { label: "Tasks", labels: { fr: "Tâches", "pt-br": "Tarefas" } };
    assert.equal(navLabel(item, "fr-FR"), "Tâches");
    assert.equal(navLabel(item, "pt-BR"), "Tarefas");
    assert.equal(navLabel(item, "de"), "Tasks");
    assert.equal(navLabel({ label: "X" }, "fr"), "X");
  });
});

describe("navTree", () => {
  it("places entries by their declared section, in the default section order", () => {
    const tree = navTree(manifest, config);
    assert.deepEqual(
      tree.map((s) => [s.id, s.nodes.map((n) => n.path)]),
      [
        ["product", ["/ui/vault"]],
        ["other", ["/ui/monitor"]],
        ["billing", ["module:billing"]],
        ["team", ["/ui/desk"]],
      ],
    );
    const desk = tree[3]!.nodes[0]!;
    assert.equal(desk.icon, "inbox");
    assert.deepEqual(
      desk.children.map((c) => [c.path, c.locked, c.badge]),
      [
        ["/ui/desk/tickets", false, null],
        ["/ui/desk/tasks", true, "/desk/b/tasks"],
      ],
    );
    assert.equal(tree[1]!.nodes[0]!.icon, null, "an entry without an icon");
    assert.equal(tree[0]!.nodes[0]!.children[0]!.locked, true);
  });

  it("lets the product reorder sections, move entries and order within a section", () => {
    const tree = navTree(manifest, config, {
      sections: [{ id: "operations", label: { en: "Ops", fr: "Exploitation" } }, { id: "billing" }, { id: "team" }],
      place: { monitor: "operations", "/ui/billing/quotes": "team" },
      order: ["/ui/billing/quotes", "desk"],
      hide: ["vault"],
    });
    assert.deepEqual(
      tree.map((s) => [s.id, s.nodes.map((n) => n.path)]),
      [
        ["operations", ["/ui/monitor"]],
        ["billing", ["/ui/billing/subscriptions"]],
        ["team", ["/ui/billing/quotes", "/ui/desk"]],
      ],
    );
    assert.equal(sectionLabel(tree[0]!, "fr"), "Exploitation");
    assert.equal(sectionLabel(tree[1]!, "fr"), "Billing", "a section outside the defaults title-cases its id");
    assert.equal(sectionLabel({ id: "lab-tools", label: null }, "en"), "Lab tools");
  });

  it("groups a module's several entries in one section, labelled by the layout", () => {
    const tree = navTree(manifest, config, { modules: { billing: { label: { en: "Billing", fr: "Facturation" }, icon: "credit-card" } } });
    const billing = tree.find((s) => s.id === "billing")!;
    assert.equal(billing.nodes.length, 1);
    const group = billing.nodes[0]!;
    assert.equal(group.path, "module:billing");
    assert.equal(navLabel(group, "fr"), "Facturation");
    assert.equal(group.icon, "credit-card");
    assert.deepEqual(group.children.map((c) => c.path), ["/ui/billing/subscriptions", "/ui/billing/quotes"]);
    assert.equal(group.badge, null);
    const flat = navTree(manifest, config, { flat: ["billing"] });
    assert.equal(flat.find((s) => s.id === "billing")!.nodes.length, 2, "opted out");
    const unnamed = navTree(manifest, config).find((s) => s.id === "billing")!.nodes[0]!;
    assert.equal(unnamed.label, "Billing", "title-cased module id");
    assert.equal(unnamed.icon, "repeat", "first page's icon");
  });

  it("knows the curated sections", () => {
    const ids = DEFAULT_SECTIONS.map((s) => s.id);
    assert.deepEqual(ids, ["product", "operations", "other", "settings"]);
    for (const s of DEFAULT_SECTIONS) assert.ok(s.label.en && s.label.fr, s.id);
  });

  it("leaves module-catalogue sections to the product, title-cased until it names them", () => {
    const tree = navTree(manifest, config);
    assert.equal(sectionLabel(tree.find((s) => s.id === "team")!, "fr"), "Team");
  });
});

describe("navPages", () => {
  it("lists every reachable page once, groups by their pages, with the trail", () => {
    const pages = navPages(navTree(manifest, config), "fr");
    assert.deepEqual(
      pages.map((p) => [p.path, p.label, p.trail, p.locked]),
      [
        ["/ui/vault/keys", "Keys", ["Produit", "Vault"], true],
        ["/ui/monitor", "Monitoring", ["Autres"], false],
        ["/ui/billing/subscriptions", "Subscriptions", ["Billing", "Billing"], false],
        ["/ui/billing/quotes", "Quotes", ["Billing", "Billing"], false],
        ["/ui/desk/tickets", "Tickets", ["Team", "Bureau"], false],
        ["/ui/desk/tasks", "Tâches", ["Team", "Bureau"], true],
      ],
    );
  });
});

describe("badges", () => {
  it("parses what a badge endpoint answers, ignoring junk", () => {
    assert.deepEqual(parseBadge({ count: 3, tone: "danger" }), { count: 3, tone: "danger" });
    assert.deepEqual(parseBadge({ count: null, tone: "warning" }), { count: null, tone: "warning" });
    assert.equal(parseBadge({ count: 0, tone: "neutral" }), null, "nothing to show");
    assert.equal(parseBadge({ count: null, tone: "neutral" }), null);
    assert.deepEqual(parseBadge({ count: 2, tone: "loud" }), { count: 2, tone: "neutral" });
    assert.equal(parseBadge("nope"), null);
    assert.equal(parseBadge({ count: -1 }), null);
  });

  it("fetches every url once; a failure is no badge", async () => {
    const calls: string[] = [];
    const fake = async (url: string) => {
      calls.push(url);
      if (url === "/boom") throw new Error("down");
      if (url === "/500") return new Response("x", { status: 500 });
      return new Response(JSON.stringify({ count: url.length, tone: "info" }), { status: 200 });
    };
    const got = await fetchBadges(["/a", "/a", "/boom", "/500", "/bcd"], fake);
    assert.deepEqual(calls.sort(), ["/500", "/a", "/bcd", "/boom"]);
    assert.deepEqual(got, { "/a": { count: 2, tone: "info" }, "/bcd": { count: 4, tone: "info" } });
  });

  it("sums a group's children, keeping the loudest tone", () => {
    assert.deepEqual(
      badgeTotal([{ count: 2, tone: "info" }, null, { count: 1, tone: "danger" }, { count: null, tone: "warning" }]),
      { count: 3, tone: "danger" },
    );
    assert.equal(badgeTotal([null, undefined]), null);
  });
});
