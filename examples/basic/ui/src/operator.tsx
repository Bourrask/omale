// The operator surface: its own bundle, served only on the operator
// listener, reading the operator-only `GET /tasks/by-org`.
import { defineRemote, type RemoteProps } from "@omale/shell-kit/remote";
import { useLoad } from "./load";

interface OrgTasks {
  org_id: string;
  tasks: number;
}

export default defineRemote({
  routes: { "/ui/all-tasks": AllTasksPage },
});

function AllTasksPage({ shell }: RemoteProps) {
  const rows = useLoad(() => shell.json<OrgTasks[]>("/tasks/by-org"), null);
  return (
    <section>
      <h1>All tasks</h1>
      {rows.error && <p role="alert">{rows.error}</p>}
      <table>
        <thead>
          <tr>
            <th align="left">Org</th>
            <th align="right">Tasks</th>
          </tr>
        </thead>
        <tbody>
          {(rows.data ?? []).map((r) => (
            <tr key={r.org_id}>
              <td>{r.org_id}</td>
              <td align="right">{r.tasks}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </section>
  );
}
