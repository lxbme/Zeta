import React from "react";
import ReactDOM from "react-dom/client";
import { invoke, isTauri } from "@tauri-apps/api/core";
import favicon from "../../../brand/favicon.svg?no-inline";
import App from "./App";
import "./index.css";

if (isTauri()) {
  void invoke("show_panel", { dark: document.documentElement.dataset.theme === "dark" });
}

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <link rel="icon" type="image/svg+xml" href={favicon} />
    <App />
  </React.StrictMode>
);
