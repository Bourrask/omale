// The user surface, served on the app listener. Each page talks only to its
// own module's API: `shell.json("/tasks", { org: true })` is
// `GET /orgs/<current org>/tasks`, since `tasks` mounts at the root.
import { useState, type FormEvent } from "react";
import { defineRemote, type RemoteProps } from "@omale/shell-kit/remote";
import { useLoad } from "./load";

interface Task {
  id: string;
  title: string;
}

export default defineRemote({
  routes: { "/ui/tasks": TasksPage, "/ui/report": ReportPage },
});

function TasksPage({ shell }: RemoteProps) {
  const tasks = useLoad(() => shell.json<Task[]>("/tasks", { org: true }), shell.org);
  const [title, setTitle] = useState("");
  const [addError, setAddError] = useState<string | null>(null);
  const add = async (e: FormEvent) => {
    e.preventDefault();
    try {
      await shell.json("/tasks", { method: "POST", org: true, jsonBody: { title } });
      setTitle("");
      setAddError(null);
      tasks.reload();
    } catch (err) {
      setAddError(String(err));
    }
  };
  return (
    <section>
      <h1>Tasks</h1>
      <form onSubmit={add} style={{ display: "flex", gap: "0.5rem", margin: "1rem 0" }}>
        <input
          aria-label="Title"
          value={title}
          required
          onChange={(e) => setTitle(e.target.value)}
          style={field}
        />
        <button type="submit" style={button}>
          Add
        </button>
      </form>
      {(addError ?? tasks.error) && <p role="alert">{addError ?? tasks.error}</p>}
      <ul>
        {(tasks.data ?? []).map((t) => (
          <li key={t.id}>{t.title}</li>
        ))}
      </ul>
    </section>
  );
}

// The shell shows this page locked, and never loads it, for an org without
// `reports.premium`; the route it calls refuses such an org too.
function ReportPage({ shell }: RemoteProps) {
  const report = useLoad(() => shell.json<{ total: number }>("/tasks/report", { org: true }), shell.org);
  return (
    <section>
      <h1>Report</h1>
      {report.error && <p role="alert">{report.error}</p>}
      {report.data && <p>Tasks in {shell.org}: {report.data.total}</p>}
    </section>
  );
}

// Remotes style against the shell's theme variables.
const field = {
  padding: "0.4rem 0.6rem",
  border: "1px solid hsl(var(--input))",
  borderRadius: "var(--radius)",
  background: "hsl(var(--background))",
  color: "hsl(var(--foreground))",
};
const button = {
  ...field,
  background: "hsl(var(--primary))",
  color: "hsl(var(--primary-foreground))",
  cursor: "pointer",
};
