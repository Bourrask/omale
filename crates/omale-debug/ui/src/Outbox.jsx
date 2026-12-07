import { useState } from "react";
import { readersOf } from "./contracts.js";
import { useApi } from "./api.js";
import { ModChip, StatusPill, fmtTime, ShortId, Payload, Table, ModuleFilter, PageHead, Loading, ApiError } from "./parts.jsx";

// Delivery status is an attribute of the event, so it lives in the row's
// expansion rather than on a page of its own.
export function Outbox({ live }) {
  const { data, error } = useApi("/outbox", live);
  const { data: contracts } = useApi("/contracts", false);
  const [mod, setMod] = useState(null);
  if (!data) return <Loading error={error} />;
  const names = [...new Set(data.map((r) => r.module))];
  const rows = data.filter((r) => mod === null || r.module === mod);
  const consumersOf = (subject) =>
    readersOf(contracts ?? [], subject);
  return (
    <>
      <PageHead title="Outbox" />
      {error && <ApiError error={error} />}
      <ModuleFilter modules={names} value={mod} onChange={setMod} />
      <Table
        empty="empty — everything relayed"
        cols={[
          { h: "module", cell: (r) => <ModChip modules={names} name={r.module} /> },
          { h: "seq", num: true, cell: (r) => r.seq },
          { h: "subject", cell: (r) => <code>{r.subject}</code> },
          { h: "event", cell: (r) => <ShortId id={r.event_id} /> },
          { h: "state", cell: (r) => <StatusPill status={r.relayed ? "relayed" : "pending"} /> },
          { h: "staged at", cell: (r) => <span className="time">{fmtTime(r.created_at)}</span> },
        ]}
        rows={rows.map((r) => ({ ...r, __key: `${r.module}:${r.seq}` }))}
        expand={(r) => (
          <div className="event-detail">
            <Payload value={r.payload} />
            <EventFate eventId={r.event_id} consumers={consumersOf(r.subject)} names={names} />
          </div>
        )}
      />
    </>
  );
}

// Who acknowledged this event, and how — plus declared consumers that have
// not seen it (never arrived / not yet relayed).
function EventFate({ eventId, consumers, names }) {
  const { data, error } = useApi(`/event/${eventId}`, false);
  if (!data) return <Loading error={error} />;
  const seen = new Map(data.deliveries.map((d) => [d.module, d]));
  const dead = new Map(data.dlq.map((d) => [d.module, d]));
  const all = [...new Set([...consumers, ...seen.keys(), ...dead.keys()])];
  return (
    <div className="fate">
      <div className="fate-title">deliveries</div>
      {all.length === 0 && <div className="empty">no declared consumers for this subject</div>}
      {all.map((m) => {
        const d = seen.get(m);
        const dl = dead.get(m);
        return (
          <div key={m} className="fate-row">
            <ModChip modules={names} name={m} />
            {dl ? (
              <>
                <StatusPill status="dead-lettered" />
                <span className="err">{dl.error}</span>
                <span className="time">{dl.attempts} attempts</span>
              </>
            ) : d ? (
              <>
                <StatusPill status={d.status} />
                {d.reason && <span className="time">{d.reason}</span>}
                <span className="time">{fmtTime(d.seen_at)}</span>
              </>
            ) : (
              <StatusPill status="not delivered" />
            )}
          </div>
        );
      })}
    </div>
  );
}
