import { useMemo, useRef, useState } from "react";
import { EXTERNAL, aggregateEdges, columnLayout, contractEdges, edgeWidth } from "./contracts.js";
import { FlowLegend, ModuleChips } from "./FlowParts.jsx";

const W = 900, NW = 200, NH = 42, GAP = 14, ROW = NH + GAP, TOP = 30, BOTTOM = 10, ARROW = 9;

export function ColumnGraph({ contracts, colorOf, selected, onSelect, unwired }) {
  const key = JSON.stringify(contracts);
  const { agg, layout } = useMemo(() => {
    const { edges, external } = contractEdges(contracts);
    const agg = aggregateEdges([...edges, ...external]);
    return { agg, layout: columnLayout(contracts.map((c) => c.module), agg) };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  const [hover, setHover] = useState(null);
  const [hot, setHot] = useState(null);
  const [tip, setTip] = useState(null);
  const box = useRef(null);

  if (agg.length === 0)
    return <div className="empty">no produces/consumes/replicates declared in this profile</div>;

  const { left, right, isolated } = layout;
  const rows = Math.max(left.length, right.length);
  const h = TOP + rows * ROW - GAP + BOTTOM;
  const topOf = (list, m) => TOP + ((rows - list.length) * ROW) / 2 + list.indexOf(m) * ROW;
  const li = new Map(left.map((m, i) => [m, i]));
  const ri = new Map(right.map((m, i) => [m, i]));
  // Ports: a node's edges fan out over its height in the order of their other
  // end, so edges leaving one node never cross each other at the node.
  const kindOrder = (e) => (e.kind === "consumes" ? 0 : 1);
  const port = (e, side) => {
    const own = side === "from" ? left : right;
    const other = side === "from" ? ri : li;
    const peers = agg
      .filter((x) => x[side] === e[side])
      .sort((a, b) =>
        other.get(side === "from" ? a.to : a.from) - other.get(side === "from" ? b.to : b.from) ||
        kindOrder(a) - kindOrder(b));
    const k = peers.indexOf(e);
    return topOf(own, e[side]) + (NH * (k + 1)) / (peers.length + 1);
  };

  const color = (m) => (m === EXTERNAL ? "var(--muted)" : colorOf(m));
  const active = hover ?? selected;
  const hotEdge = hot === null ? null : agg[hot];
  const touches = (e, m) => e.from === m || e.to === m;
  const edgeLit = (e) => (hotEdge ? e === hotEdge : active ? touches(e, active) : true);
  const neighbours = active ? new Set(agg.filter((e) => touches(e, active)).flatMap((e) => [e.from, e.to])) : null;
  const nodeLit = (m) =>
    hotEdge ? touches(hotEdge, m) : neighbours ? neighbours.has(m) || m === active : true;
  const focused = Boolean(hotEdge || active);
  const subjectsOut = (m) => new Set(agg.filter((e) => e.from === m).flatMap((e) => e.subjects)).size;
  const subjectsIn = (m) => new Set(agg.filter((e) => e.to === m).flatMap((e) => e.subjects)).size;

  const moveTip = (ev, e) => {
    const r = box.current.getBoundingClientRect();
    setTip({ x: ev.clientX - r.left + box.current.scrollLeft, y: ev.clientY - r.top, e });
  };

  const node = (m, side) => {
    const x = side === "left" ? 0 : W - NW;
    const y = topOf(side === "left" ? left : right, m);
    const n = side === "left" ? subjectsOut(m) : subjectsIn(m);
    const u = side === "right" ? unwired.get(m) ?? 0 : 0;
    const sub = m === EXTERNAL
      ? `framework records · ${n}`
      : `${side === "left" ? "produces" : "reads"} ${n} subject${n === 1 ? "" : "s"}${u ? ` · ${u} unwired` : ""}`;
    return (
      <g
        key={side + m}
        className={`cnode ${nodeLit(m) ? "" : "dim"} ${selected === m ? "sel" : ""}`}
        tabIndex={0}
        role="button"
        aria-pressed={selected === m}
        aria-label={`${m}: ${sub}`}
        onMouseEnter={() => setHover(m)}
        onMouseLeave={() => setHover(null)}
        onFocus={() => setHover(m)}
        onBlur={() => setHover(null)}
        onClick={() => m !== EXTERNAL && onSelect(selected === m ? null : m)}
        onKeyDown={(ev) => {
          if ((ev.key === "Enter" || ev.key === " ") && m !== EXTERNAL) {
            ev.preventDefault();
            onSelect(selected === m ? null : m);
          }
        }}
      >
        <rect className="gnode" x={x} y={y} width={NW} height={NH} rx="8" />
        <rect x={side === "left" ? x + NW - 4 : x + 1} y={y + 7} width="3" height={NH - 14} rx="1.5" fill={color(m)} />
        <text className="gnode-label" x={x + 14} y={y + 18}>{m}</text>
        <text className="gnode-sub" x={x + 14} y={y + 32}>{sub}</text>
        {u > 0 && <circle className="unwired-ring" cx={x + NW - 14} cy={y + 14} r="4.5" />}
      </g>
    );
  };

  return (
    <div className="columns-wrap">
      <div className="graph-wrap" ref={box}>
        <svg width="100%" viewBox={`0 0 ${W} ${h}`} style={{ minWidth: 640 }} role="group"
          aria-label="event flow between modules">
          <defs>
            <marker id="cg-arrow" viewBox="0 0 10 10" refX="1" refY="5" markerWidth="4" markerHeight="4"
              orient="auto" markerUnits="strokeWidth">
              <path d="M0 0 10 5 0 10Z" fill="context-stroke" />
            </marker>
          </defs>
          <text className="col-head" x={0} y={14}>producer</text>
          <text className="col-head" x={W} y={14} textAnchor="end">reader</text>
          {agg.map((e, i) => {
            const y1 = port(e, "from"), y2 = port(e, "to");
            const x1 = NW, x2 = W - NW - ARROW, mx = (x1 + x2) / 2;
            const d = `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`;
            const lit = edgeLit(e);
            return (
              <g key={`${e.from}>${e.to}:${e.kind}`}>
                <path d={d} className="cedge" stroke={color(e.from)} strokeWidth={edgeWidth(e.count)}
                  strokeDasharray={e.kind === "replicates" ? "7 4" : undefined}
                  markerEnd="url(#cg-arrow)"
                  opacity={lit ? (focused ? 0.95 : 0.55) : 0.07} />
                {lit && focused && e.count > 1 && (
                  <text className="cedge-count" x={x2 - 14} y={y2 - 5} textAnchor="end">{e.count}</text>
                )}
                <path d={d} className="gedge-hit"
                  onMouseEnter={(ev) => { setHot(i); moveTip(ev, e); }}
                  onMouseMove={(ev) => moveTip(ev, e)}
                  onMouseLeave={() => { setHot(null); setTip(null); }} />
              </g>
            );
          })}
          {left.map((m) => node(m, "left"))}
          {right.map((m) => node(m, "right"))}
        </svg>
        {tip && (
          <div className="edge-tip" style={{ left: tip.x + 12, top: tip.y + 12 }}>
            <b>{tip.e.from} → {tip.e.to}</b> · {tip.e.kind} · {tip.e.count}
            {tip.e.subjects.map((s) => <div key={s} className="mono">{s}</div>)}
          </div>
        )}
      </div>
      <ModuleChips linked={[]} isolated={isolated} colorOf={colorOf} selected={selected}
        unwired={unwired} onHover={setHover} onSelect={onSelect} />
      <FlowLegend />
    </div>
  );
}
