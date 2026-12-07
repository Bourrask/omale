// Producers drift left and readers right, so flow reads left to right.
// Seeded start positions and a warm-up give the same layout on every load.
import { useEffect, useMemo, useRef, useState } from "react";
import ForceGraph2D from "react-force-graph-2d";
import { forceCollide, forceX, forceY } from "d3-force-3d";
import {
  EXTERNAL, bubbleGraph, collideRadius, edgeWidth, neighbourhood, nodeRadius, seedPositions,
} from "./contracts.js";
import { FlowLegend, ModuleChips } from "./FlowParts.jsx";

const PINS = "omale-debug-pins";
const loadPins = () => {
  try { return JSON.parse(localStorage.getItem(PINS)) ?? {}; } catch { return {}; }
};
const savePins = (pins) => {
  try { localStorage.setItem(PINS, JSON.stringify(pins)); } catch { /* per-viewer convenience */ }
};

const css = (name) =>
  getComputedStyle(document.documentElement).getPropertyValue(name).trim() || "#888888";
const fade = (hex, a) =>
  /^#[0-9a-f]{6}$/i.test(hex) ? hex + Math.round(a * 255).toString(16).padStart(2, "0") : hex;
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const endId = (end) => (typeof end === "object" && end !== null ? end.id : end);
const EMPTY = { nodes: [], links: [] };
const LABEL = 11; // label font size in graph units
const SPREAD = 360; // how far pure producers / pure readers drift from centre

export function BubbleGraph({ contracts, colorOf, selected, onSelect, unwired }) {
  const wrap = useRef(null);
  const fg = useRef(null);
  const [width, setWidth] = useState(0);
  const [ready, setReady] = useState(false);
  const [hover, setHover] = useState(null);
  const hoverRef = useRef(null);
  const [hoverLink, setHoverLink] = useState(null);
  const [pinCount, setPinCount] = useState(() => Object.keys(loadPins()).length);
  const [, setThemeTick] = useState(0);
  const fitted = useRef(false);

  // Auto-refresh refetches an identical payload every few seconds, and a new
  // graph would restart the simulation.
  const key = JSON.stringify(contracts);
  const data = useMemo(() => {
    const g = bubbleGraph(contracts);
    const seeds = seedPositions(g.nodes.map((n) => n.id));
    const pins = loadPins();
    const maxDegree = Math.max(0, ...g.nodes.map((n) => n.degree));
    for (const n of g.nodes) {
      n.r = nodeRadius(n.degree, maxDegree);
      const out = g.links.filter((l) => l.source === n.id).length;
      const inn = g.links.filter((l) => l.target === n.id).length;
      n.flow = (inn - out) / Math.max(1, inn + out); // -1 pure producer … +1 pure reader
      const pin = pins[n.id];
      if (pin) {
        n.x = n.fx = pin.x;
        n.y = n.fy = pin.y;
      } else {
        n.x = seeds[n.id].x + n.flow * SPREAD;
        n.y = seeds[n.id].y;
      }
    }
    fitted.current = false;
    return g;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);

  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const ro = new ResizeObserver(([e]) => setWidth(Math.max(320, Math.floor(e.contentRect.width))));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // The canvas reads theme tokens while drawing: redraw on a theme switch.
  useEffect(() => {
    const bump = () => setThemeTick((t) => t + 1);
    const mo = new MutationObserver(bump);
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    const mq = matchMedia("(prefers-color-scheme: dark)");
    mq.addEventListener("change", bump);
    return () => { mo.disconnect(); mq.removeEventListener("change", bump); };
  }, []);

  // Forces are set once, before any data reaches the graph, so the warm-up
  // runs with them.
  const mounted = width > 0;
  useEffect(() => {
    const g = fg.current;
    if (!g || ready) return;
    g.d3Force("charge").strength(-340).distanceMax(700);
    g.d3Force("link").distance((l) => 60 + (l.source.r ?? 12) + (l.target.r ?? 12)).strength(0.35);
    g.d3Force("collide", forceCollide((n) => collideRadius(n.r, n.id)).strength(1).iterations(3));
    g.d3Force("x", forceX((n) => n.flow * SPREAD).strength(0.22));
    g.d3Force("y", forceY(0).strength(0.16));
    g.d3Force("center", null);
    setReady(true);
  }, [mounted, ready]);

  // Keep the frame on a resize once the layout is framed.
  useEffect(() => {
    if (fitted.current) fg.current?.zoomToFit(0, 36);
  }, [width]);

  const height = Math.round(Math.min(720, Math.max(440, width * 0.55)));
  const active = hover ?? selected;
  const nb = useMemo(() => neighbourhood(data.links, active), [data, active]);
  const linkIndex = useMemo(() => new Map(data.links.map((l, i) => [l, i])), [data]);
  const litLink = (l) => (hoverLink ? l === hoverLink : nb ? nb.links.has(linkIndex.get(l)) : true);
  const litNode = (id) =>
    hoverLink ? id === endId(hoverLink.source) || id === endId(hoverLink.target) : nb ? nb.nodes.has(id) : true;
  const baseColor = (id) => (id === EXTERNAL ? css("--muted") : css(colorOf(id).slice(4, -1)));
  const linkColor = (l) => {
    const c = baseColor(endId(l.source));
    return litLink(l) ? (nb || hoverLink ? c : fade(c, 0.7)) : fade(c, 0.08);
  };

  const hoverNode = (n) => {
    hoverRef.current = n;
    setHover(n?.id ?? null);
  };
  const pin = (n) => {
    n.fx = n.x;
    n.fy = n.y;
    const pins = loadPins();
    pins[n.id] = { x: Math.round(n.x), y: Math.round(n.y) };
    savePins(pins);
    setPinCount(Object.keys(pins).length);
  };
  const unpin = (n) => {
    delete n.fx;
    delete n.fy;
    n.fx = undefined;
    n.fy = undefined;
    const pins = loadPins();
    delete pins[n.id];
    savePins(pins);
    setPinCount(Object.keys(pins).length);
    fg.current?.d3ReheatSimulation();
  };
  const unpinAll = () => {
    for (const n of data.nodes) { n.fx = undefined; n.fy = undefined; }
    savePins({});
    setPinCount(0);
    fg.current?.d3ReheatSimulation();
  };
  const fit = () => fg.current?.zoomToFit(400, 36);

  const drawLabels = (ctx, scale) => {
    // ~12px on screen when zoomed in; never above LABEL graph units (what the
    // collision radius assumes), never below 9px on screen.
    const size = Math.max(9 / scale, Math.min(LABEL, 12 / scale));
    ctx.font = `600 ${size}px system-ui, sans-serif`;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    const surface = css("--surface");
    const ink = css("--ink");
    // Lit labels drawn last, so they are never covered.
    const nodes = [...data.nodes].sort((a, b) => Number(litNode(a.id)) - Number(litNode(b.id)));
    for (const n of nodes) {
      if (n.x === undefined) continue;
      const w = ctx.measureText(n.id).width + size * 0.9;
      const h = size * 1.5;
      const y = n.y + n.r + 4 / scale + h / 2;
      ctx.globalAlpha = litNode(n.id) ? 1 : 0.25;
      ctx.fillStyle = fade(surface, 0.88);
      ctx.beginPath();
      ctx.roundRect(n.x - w / 2, y - h / 2, w, h, h / 2.5);
      ctx.fill();
      ctx.fillStyle = ink;
      ctx.fillText(n.id, n.x, y + size * 0.04);
    }
    ctx.globalAlpha = 1;
  };

  if (data.links.length === 0)
    return <div className="empty">no produces/consumes/replicates declared in this profile</div>;

  return (
    <div className="bubble-wrap">
      <div
        ref={wrap}
        className="bubble-canvas"
        onDoubleClick={() => hoverRef.current && unpin(hoverRef.current)}
      >
        {mounted && (
          <ForceGraph2D
            ref={fg}
            graphData={ready ? data : EMPTY}
            width={width}
            height={height}
            backgroundColor="rgba(0,0,0,0)"
            warmupTicks={300}
            cooldownTicks={120}
            minZoom={0.25}
            maxZoom={5}
            onEngineStop={() => {
              // Frame the settled layout once; later stops (after a drag)
              // keep the user's zoom.
              if (fitted.current || !ready) return;
              fitted.current = true;
              fg.current?.zoomToFit(400, 36);
            }}
            nodeRelSize={1}
            nodeVal={(n) => n.r ** 2}
            nodeLabel={(n) =>
              `<b>${esc(n.id)}</b> · ${n.degree} link${n.degree === 1 ? "" : "s"}${n.fx !== undefined ? " · pinned (double-click to unpin)" : ""}`}
            nodeCanvasObject={(n, ctx, scale) => {
              const lit = litNode(n.id);
              ctx.globalAlpha = lit ? 1 : 0.18;
              ctx.beginPath();
              ctx.arc(n.x, n.y, n.r, 0, 2 * Math.PI);
              ctx.fillStyle = baseColor(n.id);
              ctx.fill();
              ctx.lineWidth = 2 / scale;
              ctx.strokeStyle = css("--surface");
              ctx.stroke();
              if (selected === n.id || hover === n.id) {
                ctx.beginPath();
                ctx.arc(n.x, n.y, n.r + 3.5 / scale, 0, 2 * Math.PI);
                ctx.lineWidth = (selected === n.id ? 2.5 : 1.5) / scale;
                ctx.strokeStyle = css("--ink");
                ctx.stroke();
              }
              if ((unwired.get(n.id) ?? 0) > 0) {
                ctx.beginPath();
                ctx.arc(n.x, n.y, n.r + 7 / scale, 0, 2 * Math.PI);
                ctx.setLineDash([3 / scale, 3 / scale]);
                ctx.lineWidth = 1.2 / scale;
                ctx.strokeStyle = css("--muted");
                ctx.stroke();
                ctx.setLineDash([]);
              }
              if (n.fx !== undefined) {
                ctx.beginPath();
                ctx.arc(n.x + n.r * 0.7, n.y - n.r * 0.7, 3 / scale, 0, 2 * Math.PI);
                ctx.fillStyle = css("--ink");
                ctx.fill();
              }
              ctx.globalAlpha = 1;
            }}
            nodePointerAreaPaint={(n, color, ctx) => {
              ctx.beginPath();
              ctx.arc(n.x, n.y, n.r + 3, 0, 2 * Math.PI);
              ctx.fillStyle = color;
              ctx.fill();
            }}
            onRenderFramePost={drawLabels}
            linkColor={linkColor}
            linkWidth={(l) => edgeWidth(l.count) + (l === hoverLink ? 1.5 : 0)}
            linkLineDash={(l) => (l.kind === "replicates" ? [6, 4] : null)}
            linkCurvature={(l) => l.curvature}
            linkDirectionalArrowLength={(l) => 5 + edgeWidth(l.count) * 1.3}
            linkDirectionalArrowRelPos={1}
            linkDirectionalArrowColor={linkColor}
            linkDirectionalParticles={(l) => ((nb || hoverLink) && litLink(l) ? Math.min(3, l.count) : 0)}
            linkDirectionalParticleWidth={(l) => 1.5 + edgeWidth(l.count) * 0.5}
            linkDirectionalParticleSpeed={0.006}
            linkDirectionalParticleColor={(l) => baseColor(endId(l.source))}
            linkHoverPrecision={6}
            linkLabel={(l) =>
              `<b>${esc(endId(l.source))} → ${esc(endId(l.target))}</b> · ${l.kind} · ${l.count}<br/>${l.subjects.map(esc).join("<br/>")}`}
            onNodeHover={hoverNode}
            onLinkHover={(l) => setHoverLink(l ?? null)}
            onNodeClick={(n) => onSelect(selected === n.id ? null : n.id)}
            onNodeDragEnd={pin}
            onBackgroundClick={() => onSelect(null)}
          />
        )}
        <div className="graph-tools">
          {pinCount > 0 && (
            <button type="button" className="btn" onClick={unpinAll}>unpin all</button>
          )}
          <button type="button" className="btn" onClick={fit} title="zoom to fit">fit</button>
        </div>
      </div>
      <ModuleChips
        linked={data.nodes.map((n) => n.id).filter((id) => id !== EXTERNAL)}
        isolated={data.isolated}
        colorOf={colorOf}
        selected={selected}
        unwired={unwired}
        onHover={(m) => { hoverRef.current = null; setHover(m); }}
        onSelect={onSelect}
      />
      <FlowLegend>
        <span className="time">drag to pin · double-click to unpin · scroll to zoom</span>
      </FlowLegend>
    </div>
  );
}
