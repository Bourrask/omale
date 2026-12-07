import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { shellConfig } from "@omale/shell-kit";
import { App } from "./App";
import { applyTheme, initialTheme } from "./theme";
import "./styles.css";

applyTheme(initialTheme());

const config = shellConfig();
document.title = config.title;

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App config={config} />
  </StrictMode>,
);
