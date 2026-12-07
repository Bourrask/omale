import { Fragment, useState } from "react";
import { useApi } from "./api.js";
import { ModChip, fmtTime, Payload, Table, ModuleFilter, PageHead, Loading, ApiError } from "./parts.jsx";

// Event-sourced state never crosses the outbox, so this is the only view of it.
export function EventStore({ live }) {
  const { data, error } = useApi("/es", live);
  const [mod, setMod] = useState(null);
  if (!data) return <Loading error={error} />;
  const names = data.map((m) => m.module);
  const rows = data
    .filter((m) => mod === null || m.module === mod)
    .flatMap((m) => m.streams.map((s) => ({ ...s, module: m.module })));
  return (
    <>
      <PageHead title="Event store" />
      {error && <ApiError error={error} />}
      <ModuleFilter modules={names} value={mod} onChange={setMod} />
      <Table
        empty="no event-sourced modules in this profile"
        cols={[
          { h: "module", cell: (r) => <ModChip modules={names} name={r.module} /> },
          { h: "stream", cell: (r) => <code>{r.stream_id}</code> },
          { h: "kind", cell: (r) => <code>{r.kind}</code> },
          { h: "events", num: true, cell: (r) => r.events },
          { h: "version", num: true, cell: (r) => r.last_version },
          { h: "last event", cell: (r) => <span className="time">{fmtTime(r.last_recorded_at)}</span> },
        ]}
        rows={rows.map((r) => ({ ...r, __key: `${r.module}:${r.stream_id}` }))}
        expand={(r) => <StreamEvents module={r.module} stream={r.stream_id} />}
      />
    </>
  );
}

// Enum payloads are externally tagged: {"ItemAdded": {…}} → ["ItemAdded", {…}].
function tagOf(payload) {
  if (payload && typeof payload === "object" && !Array.isArray(payload)) {
    const keys = Object.keys(payload);
    if (keys.length === 1 && typeof payload[keys[0]] === "object")
      return [keys[0], payload[keys[0]]];
  }
  return [null, payload];
}

const shortVal = (v) => {
  const s = typeof v === "string" ? v : JSON.stringify(v);
  return s.length > 26 ? s.slice(0, 12) + "…" + s.slice(-6) : s;
};

function InlineFields({ value }) {
  if (value == null || typeof value !== "object") return <code>{shortVal(value)}</code>;
  return (
    <span className="inline-fields">
      {Object.entries(value).map(([k, v]) => (
        <span key={k} className="field" title={typeof v === "string" ? v : JSON.stringify(v)}>
          <span className="fk">{k}</span>=<span className="fv">{shortVal(v)}</span>
        </span>
      ))}
    </span>
  );
}

function StreamEvents({ module, stream }) {
  const { data, error } = useApi(
    `/es/${encodeURIComponent(module)}/stream?id=${encodeURIComponent(stream)}`,
    false,
  );
  const [open, setOpen] = useState(null);
  if (!data) return <Loading error={error} />;
  return (
    <table className="stream-table">
      <tbody>
        {data.map((e) => {
          const [tag, body] = tagOf(e.payload);
          const isOpen = open === e.version;
          return (
            <Fragment key={e.version}>
              <tr className="expandable" onClick={() => setOpen(isOpen ? null : e.version)}>
                <td className="num mono">v{e.version}</td>
                <td><code>{tag ?? "-"}</code></td>
                <td className="grow"><InlineFields value={body} /></td>
                <td><span className="time">{fmtTime(e.recorded_at)}</span></td>
              </tr>
              {isOpen && (
                <tr>
                  <td colSpan={4} style={{ paddingTop: 0 }}>
                    <Payload value={e.payload} />
                  </td>
                </tr>
              )}
            </Fragment>
          );
        })}
      </tbody>
    </table>
  );
}
