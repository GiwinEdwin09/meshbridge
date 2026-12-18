import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { applyTheme, loadTheme } from "@meshbridge/shared";
import "@meshbridge/shared/theme.css";
import "uplot/dist/uPlot.min.css";
import { App } from "./App";

applyTheme(loadTheme());
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
