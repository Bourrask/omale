import { useState } from "react";
import { API, useApi } from "./api.js";
import { ModChip, fmtTime, Payload, Table, PageHead, Loading, ApiError } from "./parts.jsx";

export function Dlq({ live }) {
  const { data, error, refetch } = useApi("/dlq", live);
  const [busy, setBusy] = useState(null);
  if (!data) return <Loading error={error} />;
  const names = [...new Set(data.map((r) => r.module))];
  const replay = async (id) => {
    setBusy(id);
    try {
      await fetch(`${API}/dlq/replay/${id}`, { method: "POST" });
      refetch();
    } finally {
      setBusy(null);
    }
  };
  return (
    <>
      <PageHead title="Dead-letter queue" />
      {error && <ApiError error={error} />}
      <Table
        empty="empty"
        cols={[
          { h: "id", num: true, cell: (r) => r.id },
          { h: "module", cell: (r) => <ModChip modules={names} name={r.module} /> },
          { h: "subject", cell: (r) => <code>{r.subject}</code> },
          { h: "error", cell: (r) => <span className="err">{r.error}</span> },
          { h: "attempts", num: true, cell: (r) => r.attempts },
          { h: "at", cell: (r) => <span className="time">{fmtTime(r.created_at)}</span> },
          {
            h: "",
            cell: (r) => (
              <button className="btn danger" disabled={busy === r.id}
                onClick={(e) => { e.stopPropagation(); replay(r.id); }}>
                {busy === r.id ? "replaying…" : "replay"}
              </button>
            ),
          },
        ]}
        rows={data.map((r) => ({ ...r, __key: r.id }))}
        expand={(r) => <Payload value={r.payload} />}
      />
    </>
  );
}
