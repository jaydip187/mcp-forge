import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "../index.css";
import { initTheme } from "../lib/theme";
import { Portal } from "./Portal";

initTheme();

createRoot(document.getElementById("forge-portal")!).render(
  <StrictMode>
    <Portal />
  </StrictMode>,
);
