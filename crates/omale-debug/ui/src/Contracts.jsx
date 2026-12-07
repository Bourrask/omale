import { Fragment, useState } from "react";
import { EXTERNAL, contractEdges, moduleDetail } from "./contracts.js";
import { BubbleGraph } from "./BubbleGraph.jsx";
import { ColumnGraph } from "./ColumnGraph.jsx";
import { useApi } from "./api.js";
import { slotOf, ModChip, PageHead, Loading, ApiError } from "./parts.jsx";

const GRAPH_VIEW = "omale-debug-graph";

function useGraphView() {
  const [view, setView] = useState(() => {
    try { return localStorage.getItem(GRAPH_VIEW) || "columns"; } catch { return "columns"; }
  });
  const pick = (v) => {
    setView(v);
    try { localStorage.setItem(GRAPH_VIEW, v); } catch { /* per-viewer convenience */ }
  };
  return [view, pick];
}

export function Contracts({ live }) {
  const { data, error } = useApi("/contracts", live);
  if (!data) return <Loading error={error} />;
  const names = data.map((c) => c.module);
  return (
    <>
      <PageHead title="Contracts" />
      {error && <ApiError error={error} />}
      <EventFlow data={data} names={names} />
      <ContractsTable data={data} names={names} />
    </>
  );
}

function EventFlow({ data, names }) {
  const [view, pick] = useGraphView();
  const [selected, setSelected] = useState(null);
  const { unwired } = contractEdges(data);
  const unwiredOf = new Map();
  for (const u of unwired) unwiredOf.set(u.to, (unwiredOf.get(u.to) ?? 0) + 1);
  const shown = names.includes(selected) ? selected : null;
  const graphProps = {
    contracts: data, colorOf: (m) => slotOf(names, m), selected: shown, onSelect: setSelected, unwired: unwiredOf,
  };
  return (
    <div className="card">
      <div className="card-head">
        <h2>Event flow</h2>
        <div className="seg" role="radiogroup" aria-label="graph layout">
          {["columns", "bubbles"].map((v) => (
            <button key={v} role="radio" aria-checked={view === v}
              className={view === v ? "on" : ""} onClick={() => pick(v)}>{v}</button>
          ))}
        </div>
      </div>
      {view === "bubbles" ? <BubbleGraph {...graphProps} /> : <ColumnGraph {...graphProps} />}
      {shown && (
        <div className="flow-detail">
          <div className="flow-detail-head">
            <ModChip modules={names} name={shown} />
            <span className="spacer" />
            <button type="button" className="btn" onClick={() => setSelected(null)}>close</button>
          </div>
          <ModuleDetail detail={moduleDetail(data, shown)} names={names} />
        </div>
      )}
      {unwired.length > 0 && (
        <div className="unwired-list">
          <h3>Unwired</h3>
          {unwired.map((u) => (
            <div key={u.to + u.subject + u.kind} className="md-row">
              <ModChip modules={names} name={u.to} />
              <span className={`kind kind-${u.kind}`}>{u.kind}</span>
              <code>{u.subject}</code>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function ContractsTable({ data, names }) {
  const [open, setOpen] = useState(() => new Set());
  const toggle = (m) =>
    setOpen((s) => {
      const n = new Set(s);
      if (n.has(m)) n.delete(m);
      else n.add(m);
      return n;
    });
  return (
    <div className="card">
      <h2>Declared contracts</h2>
      <div className="table-wrap">
        <table>
          <thead><tr><th>module</th><th>produces</th><th>consumes</th><th>replicates</th></tr></thead>
          <tbody>
            {data.map((c) => (
              <Fragment key={c.module}>
                <ContractRow c={c} names={names} open={open.has(c.module)} onToggle={() => toggle(c.module)} />
                {open.has(c.module) && (
                  <tr className="contract-detail">
                    <td colSpan={4}><ModuleDetail detail={moduleDetail(data, c.module)} names={names} /></td>
                  </tr>
                )}
              </Fragment>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function ReadCell({ c, list }) {
  if (!list?.length) return <span className="time">—</span>;
  return list.map((s) => (
    <div key={s}><code>{s}</code>{(c.unwired ?? []).includes(s) && <span className="unwired-pill" title="no producer reaches this instance">unwired</span>}</div>
  ));
}

function ContractRow({ c, names, open, onToggle }) {
  return (
    <tr className="expandable" onClick={onToggle} aria-expanded={open}>
      <td><span className={`chev ${open ? "open" : ""}`} aria-hidden>▸</span><ModChip modules={names} name={c.module} /></td>
      <td>
        {c.produces.length
          ? c.produces.map((s) => (
              <div key={s} className="subject-row">
                <code>{s}</code>
                <a className="inject-link" title="stage this event as this module" onClick={(e) => e.stopPropagation()}
                  href={`#/inject?module=${encodeURIComponent(c.module)}&subject=${encodeURIComponent(s)}`}>
                  inject →
                </a>
              </div>
            ))
          : <span className="time">—</span>}
      </td>
      <td><ReadCell c={c} list={c.consumes} /></td>
      <td><ReadCell c={c} list={c.replicates} /></td>
    </tr>
  );
}

function ModuleDetail({ detail, names }) {
  const kindPill = (kind) => <span className={`kind kind-${kind}`}>{kind === "consumes" ? "consumes" : "replicates"}</span>;
  return (
    <div className="module-detail">
      <section>
        <h3>produces → read by</h3>
        {detail.produces.length === 0 && <div className="time">produces nothing</div>}
        {detail.produces.map((p) => (
          <div key={p.subject} className="md-row">
            <code>{p.subject}</code>
            <div className="md-list">
              {p.readers.length === 0
                ? <span className="time">no reader in this profile</span>
                : p.readers.map((r) => (
                    <span key={r.module + r.kind} className="md-item"><ModChip modules={names} name={r.module} />{kindPill(r.kind)}</span>
                  ))}
            </div>
          </div>
        ))}
      </section>
      <section>
        <h3>reads ← produced by</h3>
        {detail.reads.length === 0 && <div className="time">reads nothing</div>}
        {detail.reads.map((r) => (
          <div key={r.subject + r.kind} className="md-row">
            <code>{r.subject}</code>
            <div className="md-list">
              {kindPill(r.kind)}
              <span className="time">from</span>
              {r.unwired
                ? <span className="unwired-pill">unwired</span>
                : r.producers.length === 0
                ? <span className="md-item"><span className="time">{EXTERNAL}</span></span>
                : r.producers.map((m) => <span key={m} className="md-item"><ModChip modules={names} name={m} /></span>)}
            </div>
          </div>
        ))}
      </section>
    </div>
  );
}
