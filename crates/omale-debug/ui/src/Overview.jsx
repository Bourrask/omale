import { useApi } from "./api.js";
import { ModChip, PageHead, Loading, ApiError } from "./parts.jsx";

export function Overview({ live }) {
  const { data, error } = useApi("/overview", live);
  if (!data) return <Loading error={error} />;
  const mods = data.modules;
  const names = mods.map((m) => m.module);
  const pending = mods.reduce((n, m) => n + m.outbox_pending, 0);
  const rejected = mods.reduce((n, m) => n + m.inbox_rejected, 0);
  return (
    <>
      <PageHead title="Overview" />
      {error && <ApiError error={error} />}
      <div className="tiles">
        <Tile label="Modules" value={mods.length} />
        <Tile label="Outbox pending" value={pending} />
        <Tile label="Rejected deliveries" value={rejected} />
        <Tile label="Dead letters" value={data.dlq}
          tone={data.dlq > 0 ? "var(--critical)" : undefined} />
      </div>
      <div className="card">
        <h2>Modules</h2>
        <div className="table-wrap">
          <table>
            <thead>
              <tr><th>module</th><th>schema</th><th>outbox pending</th><th>deliveries done</th><th>rejected</th></tr>
            </thead>
            <tbody>
              {mods.map((m) => (
                <tr key={m.module}>
                  <td><ModChip modules={names} name={m.module} /></td>
                  <td><code>{m.schema}</code></td>
                  <td className="num">{m.outbox_pending}</td>
                  <td className="num">{m.inbox_done}</td>
                  <td className="num">{m.inbox_rejected}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </>
  );
}

function Tile({ label, value, tone }) {
  return (
    <div className="tile">
      <div className="label">{label}</div>
      <div className="value" style={tone ? { color: tone } : undefined}>{value}</div>
    </div>
  );
}
