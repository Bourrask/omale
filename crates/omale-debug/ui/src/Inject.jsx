import { useEffect, useState } from "react";
import { readersOf } from "./contracts.js";
import { API, useApi } from "./api.js";
import { ModChip, StatusPill, PageHead, Loading, ApiError } from "./parts.jsx";

// A starter payload derived from the event type's JSON schema.
function skeletonFromSchema(root, schema = root, depth = 0) {
  if (!schema || depth > 6) return null;
  const defs = root?.$defs ?? root?.definitions ?? {};
  if (schema.$ref) return skeletonFromSchema(root, defs[schema.$ref.split("/").pop()], depth + 1);
  if (schema.default !== undefined) return schema.default;
  if (schema.enum?.length) return schema.enum[0];
  const type = Array.isArray(schema.type)
    ? schema.type.find((t) => t !== "null") ?? schema.type[0]
    : schema.type;
  if (type === "object" || (!type && schema.properties)) {
    const out = {};
    for (const [k, v] of Object.entries(schema.properties ?? {}))
      out[k] = skeletonFromSchema(root, v, depth + 1);
    return out;
  }
  if (type === "array") return [];
  if (type === "string")
    return schema.format === "uuid" ? "00000000-0000-0000-0000-000000000000" : "";
  if (type === "integer" || type === "number") return 0;
  if (type === "boolean") return false;
  const alt = schema.anyOf ?? schema.oneOf;
  if (alt?.length) return skeletonFromSchema(root, alt[0], depth + 1);
  return null;
}

// The payload is free-form on purpose: send garbage to watch consumers
// reject it.
export function Inject({ params }) {
  const { data: contracts, error } = useApi("/contracts", false);
  const [module, setModule] = useState(params.get("module") || "");
  const [subject, setSubject] = useState(params.get("subject") || "");
  const [payload, setPayload] = useState("{}");
  const [result, setResult] = useState(null);
  const [sendError, setSendError] = useState(null);
  useEffect(() => {
    const m = params.get("module");
    const s = params.get("subject");
    if (m) setModule(m);
    if (s) setSubject(s);
  }, [params]);
  const list = contracts ?? [];
  const names = list.map((c) => c.module);
  const producers = list.filter((c) => c.produces.length > 0);
  const current = producers.find((c) => c.module === module) ?? producers[0];
  const subjects = current ? current.produces : [];
  const currentSubject = subjects.includes(subject) ? subject : subjects[0] ?? "";
  useEffect(() => {
    if (!current || !currentSubject) return;
    const sk = skeletonFromSchema(current.schemas?.[currentSubject]);
    setPayload(JSON.stringify(sk ?? {}, null, 2));
    setResult(null);
    setSendError(null);
  }, [current?.module, currentSubject]);
  if (!contracts) return <Loading error={error} />;
  let parsed = null, parseError = null;
  try {
    parsed = JSON.parse(payload);
  } catch (e) {
    parseError = e.message;
  }
  const send = async () => {
    setSendError(null);
    setResult(null);
    try {
      const r = await fetch(`${API}/inject`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ module: current.module, subject: currentSubject, payload: parsed }),
      });
      const v = await r.json();
      if (!r.ok) throw new Error(v.error || `${r.status}`);
      setResult(v);
    } catch (e) {
      setSendError(e.message);
    }
  };
  return (
    <>
      <PageHead title="Inject" />
      {error && <ApiError error={error} />}
      {producers.length === 0 ? (
        <div className="empty">no producers</div>
      ) : (
        <div className="card inject-card">
          <div className="form-row">
            <label>
              <span>module</span>
              <select value={current.module} onChange={(e) => setModule(e.target.value)}>
                {producers.map((c) => <option key={c.module}>{c.module}</option>)}
              </select>
            </label>
            <label>
              <span>subject</span>
              <select value={currentSubject} onChange={(e) => setSubject(e.target.value)}>
                {subjects.map((s) => <option key={s}>{s}</option>)}
              </select>
            </label>
          </div>
          <label className="form-col">
            <span>payload</span>
            <textarea rows={8} spellCheck={false} value={payload}
              onChange={(e) => { setPayload(e.target.value); setResult(null); }} />
          </label>
          <div className="form-foot">
            {parseError ? <span className="err">{parseError}</span> : <span />}
            <button className="btn primary" disabled={!!parseError} onClick={send}>stage event</button>
          </div>
          {sendError && <div className="api-error" style={{ margin: "0 1rem 1rem" }}>{sendError}</div>}
          {result && (
            <div className="inject-result">
              <StatusPill status="done" /> staged <code>{result.event_id}</code> · seq {result.seq} ·{" "}
              <a href="#/outbox">outbox</a> · <a href="#/dlq">dlq</a>
            </div>
          )}
        </div>
      )}
      {current && (
        <div className="card">
          <h2>Readers of {currentSubject || "—"}</h2>
          <div className="table-wrap">
            <table>
              <tbody>
                {contracts.filter((c) => readersOf(contracts, currentSubject).includes(c.module)).map((c) => (
                  <tr key={c.module}><td><ModChip modules={names} name={c.module} /></td></tr>
                ))}
                {readersOf(contracts, currentSubject).length === 0 && (
                  <tr><td><div className="empty">none</div></td></tr>
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}
    </>
  );
}
