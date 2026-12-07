// node --test test/  (no dependencies)
import { test } from "node:test";
import assert from "node:assert/strict";
import { contractEdges, readersOf } from "../src/contracts.js";

const contracts = [
  { module: "directory", produces: ["omale.membership.changed"], consumes: [], replicates: ["omale.grant"] },
  { module: "billing", produces: ["omale.grant"], consumes: [], replicates: ["omale.membership.changed"] },
  { module: "mail", produces: [], consumes: ["omale.email.requested"], replicates: [] },
];

test("replica edges are drawn, not only consume edges", () => {
  const { edges } = contractEdges(contracts);
  assert.deepEqual(
    edges.map((e) => `${e.from}->${e.to}:${e.subject}:${e.kind}`).sort(),
    [
      "billing->directory:omale.grant:replicates",
      "directory->billing:omale.membership.changed:replicates",
    ],
  );
});

test("a subject read with no in-profile producer hangs off the external node", () => {
  const { external } = contractEdges(contracts);
  assert.deepEqual(external, [
    { from: "omale / external", to: "mail", subject: "omale.email.requested", kind: "consumes" },
  ]);
});

test("readers of a subject include replicas", () => {
  assert.deepEqual(readersOf(contracts, "omale.grant"), ["directory"]);
  assert.deepEqual(readersOf(contracts, "omale.email.requested"), ["mail"]);
});

test("contracts without a replicates field still work", () => {
  const { edges } = contractEdges([
    { module: "a", produces: ["x"], consumes: [] },
    { module: "b", produces: [], consumes: ["x"] },
  ]);
  assert.equal(edges.length, 1);
});

import { bubbleGraph } from "../src/contracts.js";

test("bubble graph: one node per module (+ external when needed), links merged per pair and kind", () => {
  const withMail = [
    ...contracts,
    { module: "billing2", produces: ["omale.grant"], consumes: [], replicates: [] },
  ];
  const g = bubbleGraph(withMail);
  assert.deepEqual(g.nodes.map((n) => n.id).sort(), ["billing", "billing2", "directory", "mail", "omale / external"]);
  const dirIn = g.links.filter((l) => l.target === "directory");
  // directory replicates omale.grant from billing AND billing2: two links, one subject each
  assert.deepEqual(dirIn.map((l) => `${l.source}:${l.kind}:${l.subjects.join(",")}`).sort(),
    ["billing2:replicates:omale.grant", "billing:replicates:omale.grant"]);
  // degree drives bubble size
  assert.equal(g.nodes.find((n) => n.id === "directory").degree, 3);
  // a pair linked both ways is marked for the renderer to curve the links apart
  const d2b = g.links.find((l) => l.source === "directory" && l.target === "billing");
  assert.equal(d2b.bidirectional, true);
});

test("bubble graph without external reads has no external node", () => {
  const g = bubbleGraph(contracts.filter((c) => c.module !== "mail"));
  assert.ok(!g.nodes.some((n) => n.id === "omale / external"));
});

import { moduleDetail } from "../src/contracts.js";

test("module detail: readers of each produced subject, producers of each read", () => {
  const d = moduleDetail(contracts, "directory");
  assert.deepEqual(d.produces, [
    { subject: "omale.membership.changed", readers: [{ module: "billing", kind: "replicates" }] },
  ]);
  assert.deepEqual(d.reads, [
    { subject: "omale.grant", kind: "replicates", producers: ["billing"], unwired: false },
  ]);
});

test("module detail: unread produced subject has no readers; external read has no producers", () => {
  const withOrphan = [
    ...contracts,
    { module: "sources", produces: ["src.changed"], consumes: [], replicates: [] },
  ];
  assert.deepEqual(moduleDetail(withOrphan, "sources").produces, [{ subject: "src.changed", readers: [] }]);
  assert.deepEqual(moduleDetail(contracts, "mail").reads, [
    { subject: "omale.email.requested", kind: "consumes", producers: [], unwired: false },
  ]);
});

// `unwired`: optional read edges no producer reaches in this instance.
const withReports = [
  ...contracts,
  {
    module: "reports",
    produces: [],
    consumes: ["omale.subscription.changed", "omale.email.requested"],
    replicates: ["omale.membership.changed"],
    unwired: ["omale.subscription.changed"],
  },
];

test("an unwired edge is not an external read: it is listed apart", () => {
  const { external, unwired } = contractEdges(withReports);
  assert.deepEqual(unwired, [{ to: "reports", subject: "omale.subscription.changed", kind: "consumes" }]);
  assert.ok(!external.some((e) => e.subject === "omale.subscription.changed"));
  assert.ok(external.some((e) => e.to === "reports" && e.subject === "omale.email.requested"));
});

test("wired edges are drawn as before and carry no unwired mark", () => {
  const { edges } = contractEdges(withReports);
  const reportsIn = edges.filter((e) => e.to === "reports");
  assert.deepEqual(reportsIn.map((e) => `${e.from}:${e.subject}`), ["directory:omale.membership.changed"]);
});

test("the bubble graph draws no link for an unwired edge", () => {
  const g = bubbleGraph(withReports);
  assert.ok(!g.links.some((l) => l.subjects.includes("omale.subscription.changed")));
});

test("module detail marks unwired reads", () => {
  const d = moduleDetail(withReports, "reports");
  const byS = Object.fromEntries(d.reads.map((r) => [r.subject, r.unwired]));
  assert.deepEqual(byS, {
    "omale.subscription.changed": true,
    "omale.email.requested": false,
    "omale.membership.changed": false,
  });
});

import {
  aggregateEdges, edgeWidth, nodeRadius, columnLayout, countCrossings,
  neighbourhood, seedPositions, collideRadius,
} from "../src/contracts.js";

const many = [
  { module: "directory", produces: ["m.a", "m.b", "m.c"], consumes: [], replicates: [] },
  { module: "billing", produces: [], consumes: ["m.a", "m.b"], replicates: ["m.c"] },
];

test("aggregate: one edge per (producer, reader, kind) with a count and its subjects", () => {
  const { edges } = contractEdges(many);
  assert.deepEqual(aggregateEdges(edges), [
    { from: "directory", to: "billing", kind: "consumes", subjects: ["m.a", "m.b"], count: 2 },
    { from: "directory", to: "billing", kind: "replicates", subjects: ["m.c"], count: 1 },
  ]);
});

test("aggregate: a subject counted once even if listed twice", () => {
  const e = { from: "a", to: "b", kind: "consumes", subject: "x" };
  assert.equal(aggregateEdges([e, { ...e }])[0].count, 1);
});

test("bubble links carry the count", () => {
  const g = bubbleGraph(many);
  assert.deepEqual(g.links.map((l) => l.count), [2, 1]);
});

test("edge width grows with the count and is bounded", () => {
  assert.equal(edgeWidth(1), 1.5);
  assert.ok(edgeWidth(3) > edgeWidth(2));
  assert.equal(edgeWidth(1000), 6);
});

test("node radius grows with degree within a bounded range", () => {
  assert.equal(nodeRadius(0, 10), 10);
  assert.equal(nodeRadius(10, 10), 22);
  assert.ok(nodeRadius(3, 10) > nodeRadius(1, 10));
  assert.equal(nodeRadius(0, 0), 10);
});

test("modules with no edge at all are set apart, not drawn as bubbles", () => {
  const g = bubbleGraph([...many, { module: "web", produces: [], consumes: [], replicates: [] }]);
  assert.deepEqual(g.isolated, ["web"]);
  assert.ok(!g.nodes.some((n) => n.id === "web"));
});

// a→z, b→y, c→x in registration order crosses 3 times; reversed it crosses none.
const crossing = [
  { module: "a", produces: ["s.a"], consumes: [], replicates: [] },
  { module: "b", produces: ["s.b"], consumes: [], replicates: [] },
  { module: "c", produces: ["s.c"], consumes: [], replicates: [] },
  { module: "x", produces: [], consumes: ["s.c"], replicates: [] },
  { module: "y", produces: [], consumes: ["s.b"], replicates: [] },
  { module: "z", produces: [], consumes: ["s.a"], replicates: [] },
  { module: "q", produces: [], consumes: [], replicates: [] },
];

test("crossings are counted between the two columns", () => {
  const agg = aggregateEdges(contractEdges(crossing).edges);
  assert.equal(countCrossings(["a", "b", "c"], ["x", "y", "z"], agg), 3);
  assert.equal(countCrossings(["a", "b", "c"], ["z", "y", "x"], agg), 0);
});

test("columns: producers left, readers right, ordered to minimise crossings; edgeless apart", () => {
  const names = crossing.map((c) => c.module);
  const agg = aggregateEdges(contractEdges(crossing).edges);
  const l = columnLayout(names, agg);
  assert.deepEqual(l.left, ["a", "b", "c"]);
  assert.deepEqual(l.right, ["z", "y", "x"]);
  assert.deepEqual(l.isolated, ["q"]);
  assert.equal(l.crossings, 0);
  assert.deepEqual(columnLayout(names, agg), l, "deterministic");
});

test("columns: the external source is a left-column producer", () => {
  const { edges, external } = contractEdges(contracts);
  const l = columnLayout(contracts.map((c) => c.module), aggregateEdges([...edges, ...external]));
  assert.ok(l.left.includes("omale / external"));
  assert.ok(l.right.includes("mail"));
  assert.ok(!l.left.includes("mail"));
});

test("columns: never worse than registration order", () => {
  // a dense case: every ordering the heuristic returns is no worse than the input's
  const dense = ["p1", "p2", "p3", "p4"].map((m, i) => ({ module: m, produces: [`s${i}`], consumes: [], replicates: [] }))
    .concat(["r1", "r2", "r3", "r4"].map((m, i) => ({
      module: m, produces: [], consumes: [`s${(i * 3) % 4}`, `s${(i + 1) % 4}`], replicates: [],
    })));
  const agg = aggregateEdges(contractEdges(dense).edges);
  const l = columnLayout(dense.map((c) => c.module), agg);
  assert.ok(l.crossings <= countCrossings(["p1", "p2", "p3", "p4"], ["r1", "r2", "r3", "r4"], agg));
});

test("neighbourhood: the module, its neighbours and its links (ends may be objects)", () => {
  const links = [
    { source: "a", target: "b" },
    { source: { id: "c" }, target: { id: "a" } },
    { source: "b", target: "d" },
  ];
  const n = neighbourhood(links, "a");
  assert.deepEqual([...n.nodes].sort(), ["a", "b", "c"]);
  assert.deepEqual([...n.links].sort(), [0, 1]);
  assert.equal(neighbourhood(links, null), null);
});

test("seed positions are deterministic and distinct", () => {
  const p = seedPositions(["a", "b", "c"]);
  assert.deepEqual(p, seedPositions(["a", "b", "c"]));
  assert.equal(new Set(Object.values(p).map((v) => `${v.x},${v.y}`)).size, 3);
});

test("collision radius covers the label when it is wider than the bubble", () => {
  assert.ok(collideRadius(10, "a-rather-long-module-name") > collideRadius(10, "ab"));
  assert.ok(collideRadius(22, "ab") > 22);
});

test("links sharing a pair are bent apart: both directions, and both kinds one way", () => {
  const g = bubbleGraph([
    { module: "a", produces: ["x", "y"], consumes: ["z"], replicates: [] },
    { module: "b", produces: ["z"], consumes: ["x"], replicates: ["y"] },
    { module: "c", produces: [], consumes: ["x"], replicates: [] },
  ]);
  const curve = Object.fromEntries(g.links.map((l) => [`${l.source}>${l.target}:${l.kind}`, l.curvature]));
  assert.equal(curve["a>c:consumes"], 0);
  assert.ok(curve["a>b:consumes"] > 0 && curve["b>a:consumes"] > 0, "opposite directions bow to opposite sides");
  assert.notEqual(curve["a>b:consumes"], curve["a>b:replicates"]);
});

test("the collision radius clears the label drawn under the bubble", () => {
  assert.ok(collideRadius(22, "ab") >= 22 + 14);
});
