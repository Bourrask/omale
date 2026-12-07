import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";
import { useApi, useHashRoute } from "./api.js";
import { Icon, ICONS } from "./parts.jsx";
import { Overview } from "./Overview.jsx";
import { Contracts } from "./Contracts.jsx";
import { Outbox } from "./Outbox.jsx";
import { EventStore } from "./EventStore.jsx";
import { Dlq } from "./Dlq.jsx";
import { Inject } from "./Inject.jsx";

const NAV = [
  { id: "overview", label: "Overview", icon: ICONS.overview, view: Overview },
  { id: "contracts", label: "Contracts", icon: ICONS.contracts, view: Contracts },
  { id: "es", label: "Event store", icon: ICONS.es, view: EventStore },
  { id: "inject", label: "Inject", icon: ICONS.inject, view: Inject },
  { id: "outbox", label: "Outbox", icon: ICONS.outbox, view: Outbox },
  { id: "dlq", label: "DLQ", icon: ICONS.dlq, view: Dlq },
];

function App() {
  const [route, go] = useHashRoute();
  const [live, setLive] = useState(true);
  const [theme, setTheme] = useState(() => localStorage.getItem("omale-debug-theme") || "");
  const { data: overview } = useApi("/overview", live);
  useEffect(() => {
    if (theme) {
      document.documentElement.dataset.theme = theme;
      localStorage.setItem("omale-debug-theme", theme);
    } else {
      delete document.documentElement.dataset.theme;
      localStorage.removeItem("omale-debug-theme");
    }
  }, [theme]);
  const active = NAV.find((n) => n.id === route.id) ?? NAV[0];
  const View = active.view;
  const dark = theme
    ? theme === "dark"
    : window.matchMedia("(prefers-color-scheme: dark)").matches;
  return (
    <>
      <nav className="sidebar" aria-label="console sections">
        <div className="brand">omale <span className="dim">/ debug</span></div>
        {NAV.map((n) => (
          <button key={n.id} className={`nav-item ${n.id === active.id ? "active" : ""}`}
            onClick={() => go(n.id)}>
            <Icon d={n.icon} />
            <span className="grow">{n.label}</span>
            {n.id === "dlq" && overview != null && (
              <span className={`badge ${overview.dlq > 0 ? "hot" : ""}`}>{overview.dlq}</span>
            )}
          </button>
        ))}
        <div className="foot">
          <button className="toggle" onClick={() => setLive(!live)}
            title="poll the APIs every few seconds">
            <span className={`dot ${live ? "live" : ""}`} />
            auto-refresh {live ? "on" : "off"}
          </button>
          <button className="toggle" onClick={() => setTheme(dark ? "light" : "dark")}>
            <Icon d={dark ? ICONS.sun : ICONS.moon} size={13} />
            {dark ? "light mode" : "dark mode"}
          </button>
        </div>
      </nav>
      <main>
        <View live={live} params={route.params} />
      </main>
    </>
  );
}

createRoot(document.getElementById("root")).render(<App />);
