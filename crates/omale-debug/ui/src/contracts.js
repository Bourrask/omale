// A module reads another's events by `consumes` (a business reaction) or
// `replicates` (a state copy in its own schema); both are edges. `unwired`
// reads are optional edges no producer reaches in this instance: neither
// drawn nor hung off the external node, since nothing flows along them.

export const EXTERNAL = "omale / external";

const reads = (c, kind) => (kind === "consumes" ? c.consumes : c.replicates) ?? [];
const isUnwired = (c, subject) => (c.unwired ?? []).includes(subject);

/// Edges between in-profile modules, plus reads of subjects no module in
/// this profile produces (framework records, external sources), plus the
/// unwired reads.
export function contractEdges(contracts) {
  const edges = [];
  const external = [];
  const unwired = [];
  const out = { edges, external, unwired };
  for (const kind of ["consumes", "replicates"]) {
    for (const c of contracts) {
      for (const s of reads(c, kind)) addRead(out, contracts, { to: c.module, subject: s, kind, unwired: isUnwired(c, s) });
    }
  }
  return out;
}

function addRead({ edges, external, unwired }, contracts, { to, subject, kind, unwired: isUnwiredRead }) {
  if (isUnwiredRead) {
    unwired.push({ to, subject, kind });
    return;
  }
  const producers = contracts.filter((p) => p.produces.includes(subject));
  if (producers.length === 0) external.push({ from: EXTERNAL, to, subject, kind });
  for (const p of producers) edges.push({ from: p.module, to, subject, kind });
}

export function readersOf(contracts, subject) {
  return contracts
    .filter((c) => reads(c, "consumes").includes(subject) || reads(c, "replicates").includes(subject))
    .map((c) => c.module);
}

/// One edge per (producer, reader, kind) carrying its subjects: a bundle of
/// per-subject lines reads as one.
export function aggregateEdges(edges) {
  const byKey = new Map();
  for (const e of edges) {
    const key = `${e.from}\u0000${e.to}\u0000${e.kind}`;
    const agg = byKey.get(key) ?? { from: e.from, to: e.to, kind: e.kind, subjects: [], count: 0 };
    if (!agg.subjects.includes(e.subject)) {
      agg.subjects.push(e.subject);
      agg.count = agg.subjects.length;
    }
    byKey.set(key, agg);
  }
  return [...byKey.values()];
}

/// Stroke width for an aggregated edge: grows with its subject count, bounded.
export const edgeWidth = (count, min = 1.5, max = 6) => Math.min(max, min + (count - 1) * 0.75);

/// Bubble radius from a node's degree relative to the busiest node, bounded.
export const nodeRadius = (degree, maxDegree, min = 10, max = 22) =>
  maxDegree > 0 ? min + (max - min) * Math.sqrt(Math.min(degree, maxDegree) / maxDegree) : min;

/// Collision radius keeping a bubble clear of its neighbours AND of their
/// labels: the label (drawn under the bubble) is often wider than the bubble.
export const collideRadius = (r, label, charW = 3.6) => Math.max(r + 14, label.length * charW) + 10;

/// Deterministic: the simulation settles to the same layout on every load.
export function seedPositions(ids, spacing = 60) {
  const out = {};
  const golden = Math.PI * (3 - Math.sqrt(5));
  ids.forEach((id, i) => {
    const r = spacing * Math.sqrt(i + 0.5);
    const round = (v) => Math.round(v * 100) / 100;
    out[id] = { x: round(r * Math.cos(i * golden)), y: round(r * Math.sin(i * golden)) };
  });
  return out;
}

const endId = (end) => (typeof end === "object" && end !== null ? end.id : end);

/// What a hover or selection keeps lit. `null` for no focus.
export function neighbourhood(links, id) {
  if (id == null) return null;
  const nodes = new Set([id]);
  const lit = new Set();
  links.forEach((l, i) => {
    const s = endId(l.source), t = endId(l.target);
    if (s === id || t === id) {
      nodes.add(s);
      nodes.add(t);
      lit.add(i);
    }
  });
  return { nodes, links: lit };
}

/// Modules with no edge at all are returned apart (`isolated`): a force
/// layout has nothing to say about them.
export function bubbleGraph(contracts) {
  const { edges, external } = contractEdges(contracts);
  const links = aggregateEdges([...edges, ...external]).map(({ from, to, kind, subjects, count }) => ({
    source: from, target: to, kind, subjects, count,
  }));
  const pairs = new Set(links.map((l) => `${l.source}\u0000${l.target}`));
  // Curvature is relative to source→target: a pair linked both ways bows
  // to opposite sides with the same value; a pair carrying both kinds one way
  // bends the replica link further out.
  for (const l of links) {
    l.bidirectional = pairs.has(`${l.target}\u0000${l.source}`);
    const both = links.some((o) => o !== l && o.source === l.source && o.target === l.target);
    l.curvature = (l.bidirectional ? 0.2 : 0) + (both && l.kind === "replicates" ? 0.3 : 0);
  }
  const degree = (id) => links.filter((l) => l.source === id || l.target === id).length;
  const ids = contracts.map((c) => c.module);
  if (external.length) ids.push(EXTERNAL);
  return {
    nodes: ids.filter((id) => degree(id) > 0).map((id) => ({ id, degree: degree(id) })),
    links,
    isolated: ids.filter((id) => degree(id) === 0),
  };
}

/// Crossings between two columns joined by `edges` (`from` in `left`, `to` in
/// `right`): pairs whose endpoints are in opposite order.
export function countCrossings(left, right, edges) {
  const li = new Map(left.map((m, i) => [m, i]));
  const ri = new Map(right.map((m, i) => [m, i]));
  const pos = edges.map((e) => [li.get(e.from), ri.get(e.to)]);
  let n = 0;
  for (let i = 0; i < pos.length; i++)
    for (let j = i + 1; j < pos.length; j++)
      if ((pos[i][0] - pos[j][0]) * (pos[i][1] - pos[j][1]) < 0) n++;
  return n;
}

/// Columns ordered by the barycenter heuristic to minimise crossings, keeping
/// the best ordering seen (registration order included). Ties keep the
/// current order; the result is deterministic.
export function columnLayout(modules, edges) {
  const order = [...modules, EXTERNAL];
  const byOrder = (a, b) => order.indexOf(a) - order.indexOf(b);
  let left = [...new Set(edges.map((e) => e.from))].sort(byOrder);
  let right = [...new Set(edges.map((e) => e.to))].sort(byOrder);
  const touched = new Set([...left, ...right]);
  const isolated = modules.filter((m) => !touched.has(m));
  const sweep = (fixed, moving, key, other) => {
    const at = new Map(fixed.map((m, i) => [m, i]));
    const bary = new Map(moving.map((m, i) => {
      const es = edges.filter((e) => e[key] === m);
      const w = es.reduce((n, e) => n + e.count, 0);
      return [m, w ? es.reduce((n, e) => n + at.get(e[other]) * e.count, 0) / w : i];
    }));
    return moving
      .map((m, i) => [m, i])
      .sort((a, b) => bary.get(a[0]) - bary.get(b[0]) || a[1] - b[1])
      .map(([m]) => m);
  };
  let best = { left, right, crossings: countCrossings(left, right, edges) };
  for (let i = 0; i < 12 && best.crossings > 0; i++) {
    right = sweep(left, right, "to", "from");
    let c = countCrossings(left, right, edges);
    if (c < best.crossings) best = { left, right, crossings: c };
    left = sweep(right, left, "from", "to");
    c = countCrossings(left, right, edges);
    if (c < best.crossings) best = { left, right, crossings: c };
  }
  return { ...best, isolated };
}

/// A read with no producers is a framework record or an external source.
export function moduleDetail(contracts, module) {
  const self = contracts.find((c) => c.module === module);
  if (!self) return { produces: [], reads: [] };
  const produces = self.produces.map((subject) => ({
    subject,
    readers: contracts.flatMap((c) =>
      ["consumes", "replicates"]
        .filter((kind) => reads(c, kind).includes(subject))
        .map((kind) => ({ module: c.module, kind })),
    ),
  }));
  const readsList = ["consumes", "replicates"].flatMap((kind) =>
    reads(self, kind).map((subject) => ({
      subject,
      kind,
      producers: contracts.filter((p) => p.produces.includes(subject)).map((p) => p.module),
      unwired: isUnwired(self, subject),
    })),
  );
  return { produces, reads: readsList };
}
