import { useState } from "react";
import { readersOf } from "./contracts.js";
import { API, useApi } from "./api.js";
import { ModChip, StatusPill, PageHead, Loading, ApiError } from "./parts.jsx";

const SCALARS = {
  array: () => [],
  string: (schema) => (schema.format === "uuid" ? "00000000-0000-0000-0000-000000000000" : ""),
  integer: () => 0,
  number: () => 0,
  boolean: () => false,
};

function schemaType(schema) {
  if (!Array.isArray(schema.type)) return schema.type;
  return schema.type.find((t) => t !== "null") ?? schema.type[0];
}

function refTarget(root, ref) {
  const defs = root?.$defs ?? root?.definitions ?? {};
  return defs[ref.split("/").pop()];
}

// A starter payload derived from the event type's JSON schema.
function skeletonFromSchema(root, schema = root, depth = 0) {
  if (!schema || depth > 6) return null;
  if (schema.$ref) return skeletonFromSchema(root, refTarget(root, schema.$ref), depth + 1);
  if (schema.default !== undefined) return schema.default;
  if (schema.enum?.length) return schema.enum[0];
  return skeletonOfType(root, schema, depth);
}

function skeletonOfType(root, schema, depth) {
  const type = schemaType(schema);
  if (type === "object" || (!type && schema.properties)) {
    const out = {};
    for (const [k, v] of Object.entries(schema.properties ?? {}))
      out[k] = skeletonFromSchema(root, v, depth + 1);
    return out;
  }
  if (Object.hasOwn(SCALARS, type)) return SCALARS[type](schema);
  const alt = schema.anyOf ?? schema.oneOf;
  if (alt?.length) return skeletonFromSchema(root, alt[0], depth + 1);
  return null;
}

// A link's `module` / `subject` query wins over the current pick whenever
// the link changes.
function useLinkedPick(params, name) {
  const [value, setValue] = useState(params.get(name) || "");
  const [prevParams, setPrevParams] = useState(params);
  if (params !== prevParams) {
    setPrevParams(params);
    const linked = params.get(name);
    if (linked) setValue(linked);
  }
  return [value, setValue];
}

function useSelection(contracts, params) {
  const [module, setModule] = useLinkedPick(params, "module");
  const [subject, setSubject] = useLinkedPick(params, "subject");
  const producers = (contracts ?? []).filter((c) => c.produces.length > 0);
  const current = producers.find((c) => c.module === module) ?? producers[0];
  const subjects = current ? current.produces : [];
  const currentSubject = subjects.includes(subject) ? subject : subjects[0] ?? "";
  return { producers, current, subjects, currentSubject, setModule, setSubject };
}

async function stage(body) {
  const r = await fetch(`${API}/inject`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  const v = await r.json();
  if (!r.ok) throw new Error(v.error || `${r.status}`);
  return v;
}

function parsePayload(payload) {
  try {
    return { parsed: JSON.parse(payload), parseError: null };
  } catch (e) {
    return { parsed: null, parseError: e.message };
  }
}

// Picking another event type starts over from its schema's skeleton.
function useDraft(current, currentSubject) {
  const [payload, setPayload] = useState("{}");
  const [result, setResult] = useState(null);
  const [sendError, setSendError] = useState(null);
  const picked = current && currentSubject ? `${current.module}\u0000${currentSubject}` : null;
  const [prevPicked, setPrevPicked] = useState(null);
  if (picked !== prevPicked) {
    setPrevPicked(picked);
    if (picked) {
      const sk = skeletonFromSchema(current.schemas?.[currentSubject]);
      setPayload(JSON.stringify(sk ?? {}, null, 2));
      setResult(null);
      setSendError(null);
    }
  }
  const edit = (text) => { setPayload(text); setResult(null); };
  const send = async (body) => {
    setSendError(null);
    setResult(null);
    try {
      setResult(await stage(body));
    } catch (e) {
      setSendError(e.message);
    }
  };
  return { payload, edit, result, sendError, send };
}

// The payload is free-form on purpose: send garbage to watch consumers
// reject it.
export function Inject({ params }) {
  const { data: contracts, error } = useApi("/contracts", false);
  const sel = useSelection(contracts, params);
  const draft = useDraft(sel.current, sel.currentSubject);
  if (!contracts) return <Loading error={error} />;
  return (
    <>
      <PageHead title="Inject" />
      {error && <ApiError error={error} />}
      {sel.producers.length === 0 ? (
        <div className="empty">no producers</div>
      ) : (
        <InjectForm sel={sel} draft={draft} />
      )}
      {sel.current && <Readers contracts={contracts} subject={sel.currentSubject} />}
    </>
  );
}

function InjectForm({ sel, draft }) {
  const { current, currentSubject } = sel;
  const { parsed, parseError } = parsePayload(draft.payload);
  const { result, sendError } = draft;
  return (
    <div className="card inject-card">
      <div className="form-row">
        <label>
          <span>module</span>
          <select value={current.module} onChange={(e) => sel.setModule(e.target.value)}>
            {sel.producers.map((c) => <option key={c.module}>{c.module}</option>)}
          </select>
        </label>
        <label>
          <span>subject</span>
          <select value={currentSubject} onChange={(e) => sel.setSubject(e.target.value)}>
            {sel.subjects.map((s) => <option key={s}>{s}</option>)}
          </select>
        </label>
      </div>
      <label className="form-col">
        <span>payload</span>
        <textarea rows={8} spellCheck={false} value={draft.payload}
          onChange={(e) => draft.edit(e.target.value)} />
      </label>
      <div className="form-foot">
        {parseError ? <span className="err">{parseError}</span> : <span />}
        <button className="btn primary" disabled={!!parseError}
          onClick={() => draft.send({ module: current.module, subject: currentSubject, payload: parsed })}>
          stage event
        </button>
      </div>
      {sendError && <div className="api-error" style={{ margin: "0 1rem 1rem" }}>{sendError}</div>}
      {result && (
        <div className="inject-result">
          <StatusPill status="done" /> staged <code>{result.event_id}</code> · seq {result.seq} ·{" "}
          <a href="#/outbox">outbox</a> · <a href="#/dlq">dlq</a>
        </div>
      )}
    </div>
  );
}

function Readers({ contracts, subject }) {
  const names = contracts.map((c) => c.module);
  const readers = readersOf(contracts, subject);
  return (
    <div className="card">
      <h2>Readers of {subject || "—"}</h2>
      <div className="table-wrap">
        <table>
          <tbody>
            {contracts.filter((c) => readers.includes(c.module)).map((c) => (
              <tr key={c.module}><td><ModChip modules={names} name={c.module} /></td></tr>
            ))}
            {readers.length === 0 && (
              <tr><td><div className="empty">none</div></td></tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
