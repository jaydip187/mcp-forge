import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { reportCrash } from "./api";
import App from "./App";
import { CrashBoundary } from "./components/CrashScreen";
import "./index.css";
import { initTheme } from "./lib/theme";

// Light/dark: the user's choice, or the OS setting (shadcn themes key off the `dark` class).
initTheme();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <CrashBoundary fullScreen send={reportCrash}>
      <App />
    </CrashBoundary>
  </StrictMode>,
);
