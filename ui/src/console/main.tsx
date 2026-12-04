import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "../index.css";
import { initTheme } from "../lib/theme";
import { Console } from "./Console";

initTheme();

createRoot(document.getElementById("forge-console")!).render(
  <StrictMode>
    <Console />
  </StrictMode>,
);
