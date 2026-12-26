import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "../index.css";
import { CrashBoundary } from "../components/CrashScreen";
import { initTheme } from "../lib/theme";
import { reportCrash } from "./context";
import { Portal } from "./Portal";

initTheme();

createRoot(document.getElementById("forge-portal")!).render(
  <StrictMode>
    <CrashBoundary fullScreen send={reportCrash}>
      <Portal />
    </CrashBoundary>
  </StrictMode>,
);
