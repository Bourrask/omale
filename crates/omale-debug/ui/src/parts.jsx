import { useState } from "react";

// Categorical slots in fixed order (never cycled): a module keeps its slot
// for the session; module identity is always also carried by its name label.
const SLOTS = ["--s1", "--s2", "--s3", "--s4", "--s5", "--s6", "--s7", "--s8"];

export const slotOf = (modules, name) => {
  const i = modules.indexOf(name);
  return `var(${SLOTS[(i >= 0 ? i : modules.length) % SLOTS.length]})`;
};

export const Icon = ({ d, size = 15 }) => (
  <svg width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
    <path d={d} fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
  </svg>
);
export const ICONS = {
  overview: "M2 8.5 8 3l6 5.5M4 7.5V13h8V7.5",
  contracts: "M2 4h4v3H2zM10 9h4v3h-4zM6 5.5h6M12 5.5V9",
  outbox: "M8 10V2.5M5 5l3-2.5L11 5M2.5 10v3.5h11V10",
  dlq: "M8 2 14.5 13.5H1.5L8 2ZM8 6.8v3M8 11.7v.3",
  es: "M2.5 3.5h11M2.5 6.5h11M2.5 9.5h11M2.5 12.5h6",
  inject: "M14 2 7.5 8.5M14 2 9.8 13.8 7.5 8.5 2.2 6.2 14 2",
  refresh: "M13.5 8a5.5 5.5 0 1 1-1.6-3.9M13.5 2.5v2.6h-2.6",
  sun: "M8 5.2A2.8 2.8 0 1 1 8 10.8 2.8 2.8 0 0 1 8 5.2ZM8 1.6v1.2M8 13.2v1.2M1.6 8h1.2M13.2 8h1.2M3.5 3.5l.9.9M11.6 11.6l.9.9M12.5 3.5l-.9.9M4.4 11.6l-.9.9",
  moon: "M13 9.5A5.5 5.5 0 0 1 6.5 3 5.5 5.5 0 1 0 13 9.5Z",
};

export function ModChip({ modules, name }) {
  return (
    <span className="mod-chip">
      <span className="swatch" style={{ background: slotOf(modules, name) }} />
      <code>{name}</code>
    </span>
  );
}

// Status is never color alone: icon + label, reserved status hues.
export function StatusPill({ status }) {
  const spec =
    status === "done"
      ? { color: "var(--good-text)", d: "M3 8.5 6.5 12 13 4.5", label: "done" }
      : status === "rejected"
        ? { color: "var(--serious)", d: "M4 4l8 8M12 4l-8 8", label: "rejected" }
        : status === "dead-lettered"
          ? { color: "var(--critical)", d: "M8 2 14.5 13.5H1.5L8 2Z", label: "dead-lettered" }
          : { color: "var(--muted)", d: "M3 8h10", label: status };
  return (
    <span className="pill" style={{ color: spec.color }}>
      <Icon d={spec.d} size={12} />
      {spec.label}
    </span>
  );
}

export const fmtTime = (t) => (t ? t.replace(/\.\d+.*$/, "").replace("T", " ") : "");
export const ShortId = ({ id }) => (
  <span className="mono time" title={id}>{id.slice(0, 8)}…</span>
);

export function Payload({ value }) {
  return <pre className="payload mono">{JSON.stringify(value, null, 2)}</pre>;
}

export function Table({ cols, rows, empty, expand }) {
  const [open, setOpen] = useState(null);
  return (
    <div className="card">
      <div className="table-wrap">
        <table>
          <thead>
            <tr>{cols.map((c) => <th key={c.h}>{c.h}</th>)}</tr>
          </thead>
          <tbody>
            {rows.length === 0 && (
              <tr><td colSpan={cols.length}><div className="empty">{empty}</div></td></tr>
            )}
            {rows.map((row, i) => (
              <RowPair key={row.__key ?? i} cols={cols} row={row} expand={expand}
                open={open === i} onToggle={() => setOpen(open === i ? null : i)} />
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function RowPair({ cols, row, expand, open, onToggle }) {
  return (
    <>
      <tr className={expand ? "expandable" : undefined} onClick={expand ? onToggle : undefined}>
        {cols.map((c) => (
          <td key={c.h} className={c.num ? "num" : undefined}>{c.cell(row)}</td>
        ))}
      </tr>
      {expand && open && (
        <tr>
          <td colSpan={cols.length} style={{ paddingTop: 0 }}>{expand(row)}</td>
        </tr>
      )}
    </>
  );
}

export function ModuleFilter({ modules, value, onChange }) {
  return (
    <div className="filters" role="group" aria-label="filter by module">
      <button className={`chip ${value === null ? "on" : ""}`} onClick={() => onChange(null)}>
        all modules
      </button>
      {modules.map((m) => (
        <button key={m} className={`chip ${value === m ? "on" : ""}`} onClick={() => onChange(value === m ? null : m)}>
          {m}
        </button>
      ))}
    </div>
  );
}

export function PageHead({ title, children }) {
  return (
    <div className="page-head">
      <h1>{title}</h1>
      <span className="spacer" />
      {children}
    </div>
  );
}

export const Loading = ({ error }) =>
  error ? <ApiError error={error} /> : <div className="loading">loading…</div>;
export const ApiError = ({ error }) => (
  <div className="api-error">console API unreachable: {String(error.message || error)}</div>
);
