import { useMemo, useRef, useState } from "react";
import { EXTERNAL, aggregateEdges, columnLayout, contractEdges, edgeWidth } from "./contracts.js";
import { FlowLegend, ModuleChips } from "./FlowParts.jsx";

const W = 900, NW = 200, NH = 42, GAP = 14, ROW = NH + GAP, TOP = 30, BOTTOM = 10, ARROW = 9;

// Auto-refresh refetches an identical payload every few seconds: keyed on
// its JSON, the layout is not recomputed.
function useColumnData(contracts) {
  const key = JSON.stringify(contracts);
  return useMemo(() => {
    const parsed = JSON.parse(key);
    const { edges, external } = contractEdges(parsed);
    const agg = aggregateEdges([...edges, ...external]);
    return { agg, layout: columnLayout(parsed.map((c) => c.module), agg) };
  }, [key]);
}

function geometry({ left, right }, agg) {
  const rows = Math.max(left.length, right.length);
  const topOf = (list, m) => TOP + ((rows - list.length) * ROW) / 2 + list.indexOf(m) * ROW;
  const li = new Map(left.map((m, i) => [m, i]));
  const ri = new Map(right.map((m, i) => [m, i]));
  // Ports: a node's edges fan out over its height in the order of their other
  // end, so edges leaving one node never cross each other at the node.
  const kindOrder = (e) => (e.kind === "consumes" ? 0 : 1);
  const port = (e, side) => {
    const own = side === "from" ? left : right;
    const other = side === "from" ? ri : li;
    const otherEnd = (x) => other.get(side === "from" ? x.to : x.from);
    const peers = agg
      .filter((x) => x[side] === e[side])
      .sort((a, b) => otherEnd(a) - otherEnd(b) || kindOrder(a) - kindOrder(b));
    const k = peers.indexOf(e);
    return topOf(own, e[side]) + (NH * (k + 1)) / (peers.length + 1);
  };
  const nodeTop = (side, m) => topOf(side === "left" ? left : right, m);
  return { height: TOP + rows * ROW - GAP + BOTTOM, port, nodeTop };
}

function highlight(agg, active, hotEdge) {
  const touches = (e, m) => e.from === m || e.to === m;
  const neighbours = active ? new Set(agg.filter((e) => touches(e, active)).flatMap((e) => [e.from, e.to])) : null;
  const edgeLit = (e) => {
    if (hotEdge) return e === hotEdge;
    return active ? touches(e, active) : true;
  };
  const nodeLit = (m) => {
    if (hotEdge) return touches(hotEdge, m);
    return neighbours ? neighbours.has(m) || m === active : true;
  };
  return { edgeLit, nodeLit, focused: Boolean(hotEdge || active) };
}

const subjectCount = (edges) => new Set(edges.flatMap((e) => e.subjects)).size;

function nodeSub(m, side, n, u) {
  if (m === EXTERNAL) return `framework records · ${n}`;
  const verb = side === "left" ? "produces" : "reads";
  return `${verb} ${n} subject${n === 1 ? "" : "s"}${u ? ` · ${u} unwired` : ""}`;
}

export function ColumnGraph({ contracts, colorOf, selected, onSelect, unwired }) {
  const { agg, layout } = useColumnData(contracts);
  const [hover, setHover] = useState(null);
  const [hot, setHot] = useState(null);
  const [tip, setTip] = useState(null);
  const box = useRef(null);

  if (agg.length === 0)
    return <div className="empty">no produces/consumes/replicates declared in this profile</div>;

  const { left, right, isolated } = layout;
  const geo = geometry(layout, agg);
  const color = (m) => (m === EXTERNAL ? "var(--muted)" : colorOf(m));
  const lit = highlight(agg, hover ?? selected, hot === null ? null : agg[hot]);

  const moveTip = (ev, e) => {
    const r = box.current.getBoundingClientRect();
    setTip({ x: ev.clientX - r.left + box.current.scrollLeft, y: ev.clientY - r.top, e });
  };
  const nodeProps = { geo, lit, color, selected, setHover, onSelect };

  return (
    <div className="columns-wrap">
      <div className="graph-wrap" ref={box}>
        <svg width="100%" viewBox={`0 0 ${W} ${geo.height}`} style={{ minWidth: 640 }} role="group"
          aria-label="event flow between modules">
          <defs>
            <marker id="cg-arrow" viewBox="0 0 10 10" refX="1" refY="5" markerWidth="4" markerHeight="4"
              orient="auto" markerUnits="strokeWidth">
              <path d="M0 0 10 5 0 10Z" fill="context-stroke" />
            </marker>
          </defs>
          <text className="col-head" x={0} y={14}>producer</text>
          <text className="col-head" x={W} y={14} textAnchor="end">reader</text>
          {agg.map((e, i) => (
            <ColumnEdge key={`${e.from}>${e.to}:${e.kind}`} e={e} geo={geo} lit={lit} color={color}
              onEnter={(ev) => { setHot(i); moveTip(ev, e); }}
              onMove={(ev) => moveTip(ev, e)}
              onLeave={() => { setHot(null); setTip(null); }} />
          ))}
          {left.map((m) => (
            <ColumnNode key={"left" + m} m={m} side="left" n={subjectCount(agg.filter((e) => e.from === m))}
              u={0} {...nodeProps} />
          ))}
          {right.map((m) => (
            <ColumnNode key={"right" + m} m={m} side="right" n={subjectCount(agg.filter((e) => e.to === m))}
              u={unwired.get(m) ?? 0} {...nodeProps} />
          ))}
        </svg>
        {tip && <EdgeTip tip={tip} />}
      </div>
      <ModuleChips linked={[]} isolated={isolated} colorOf={colorOf} selected={selected}
        unwired={unwired} onHover={setHover} onSelect={onSelect} />
      <FlowLegend />
    </div>
  );
}

function ColumnEdge({ e, geo, lit, color, onEnter, onMove, onLeave }) {
  const y1 = geo.port(e, "from"), y2 = geo.port(e, "to");
  const x1 = NW, x2 = W - NW - ARROW, mx = (x1 + x2) / 2;
  const d = `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`;
  const on = lit.edgeLit(e);
  const focusedOpacity = lit.focused ? 0.95 : 0.55;
  return (
    <g>
      <path d={d} className="cedge" stroke={color(e.from)} strokeWidth={edgeWidth(e.count)}
        strokeDasharray={e.kind === "replicates" ? "7 4" : undefined}
        markerEnd="url(#cg-arrow)"
        opacity={on ? focusedOpacity : 0.07} />
      {on && lit.focused && e.count > 1 && (
        <text className="cedge-count" x={x2 - 14} y={y2 - 5} textAnchor="end">{e.count}</text>
      )}
      <path d={d} className="gedge-hit" onMouseEnter={onEnter} onMouseMove={onMove} onMouseLeave={onLeave} />
    </g>
  );
}

function ColumnNode({ m, side, n, u, geo, lit, color, selected, setHover, onSelect }) {
  const x = side === "left" ? 0 : W - NW;
  const y = geo.nodeTop(side, m);
  const sub = nodeSub(m, side, n, u);
  const toggle = () => onSelect(selected === m ? null : m);
  return (
    <g
      className={`cnode ${lit.nodeLit(m) ? "" : "dim"} ${selected === m ? "sel" : ""}`}
      tabIndex={0}
      role="button"
      aria-pressed={selected === m}
      aria-label={`${m}: ${sub}`}
      onMouseEnter={() => setHover(m)}
      onMouseLeave={() => setHover(null)}
      onFocus={() => setHover(m)}
      onBlur={() => setHover(null)}
      onClick={() => m !== EXTERNAL && toggle()}
      onKeyDown={(ev) => {
        if ((ev.key === "Enter" || ev.key === " ") && m !== EXTERNAL) {
          ev.preventDefault();
          toggle();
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
}

function EdgeTip({ tip }) {
  return (
    <div className="edge-tip" style={{ left: tip.x + 12, top: tip.y + 12 }}>
      <b>{tip.e.from} → {tip.e.to}</b> · {tip.e.kind} · {tip.e.count}
      {tip.e.subjects.map((s) => <div key={s} className="mono">{s}</div>)}
    </div>
  );
}
