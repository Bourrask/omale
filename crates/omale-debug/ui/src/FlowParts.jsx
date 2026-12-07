// The module chips are the keyboard path into the graphs, which are not
// focusable themselves.

export function FlowLegend({ children }) {
  return (
    <div className="flow-legend">
      <span>
        <svg width="30" height="10" aria-hidden="true">
          <line x1="0" y1="5" x2="22" y2="5" stroke="currentColor" strokeWidth="2" />
          <path d="M22 1.5 29 5 22 8.5Z" fill="currentColor" />
        </svg>
        consumes
      </span>
      <span>
        <svg width="30" height="10" aria-hidden="true">
          <line x1="0" y1="5" x2="22" y2="5" stroke="currentColor" strokeWidth="2" strokeDasharray="5 3" />
          <path d="M22 1.5 29 5 22 8.5Z" fill="currentColor" />
        </svg>
        replicates
      </span>
      <span>
        <svg width="30" height="10" aria-hidden="true">
          <line x1="0" y1="3" x2="30" y2="3" stroke="currentColor" strokeWidth="1" />
          <line x1="0" y1="8" x2="30" y2="8" stroke="currentColor" strokeWidth="4" />
        </svg>
        width = subjects
      </span>
      <span>
        <span className="unwired-dot" aria-hidden="true" />
        unwired optional read
      </span>
      {children}
    </div>
  );
}

export function ModuleChips({ linked, isolated, colorOf, selected, unwired, onHover, onSelect }) {
  const chip = (m) => (
    <button
      key={m}
      type="button"
      className={`flow-chip ${selected === m ? "on" : ""}`}
      aria-pressed={selected === m}
      onMouseEnter={() => onHover(m)}
      onMouseLeave={() => onHover(null)}
      onFocus={() => onHover(m)}
      onBlur={() => onHover(null)}
      onClick={() => onSelect(selected === m ? null : m)}
    >
      <span className="swatch" style={{ background: colorOf(m) }} />
      {m}
      {(unwired.get(m) ?? 0) > 0 && (
        <span className="unwired-dot" title={`${unwired.get(m)} unwired optional read(s)`} />
      )}
    </button>
  );
  return (
    <div className="flow-mods" role="group" aria-label="modules">
      {linked.map(chip)}
      {isolated.length > 0 && (
        <>
          <span className="flow-sep">no edges</span>
          {isolated.map(chip)}
        </>
      )}
    </div>
  );
}
