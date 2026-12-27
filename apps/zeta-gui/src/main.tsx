import React from "react";
import ReactDOM from "react-dom/client";
import favicon from "../../../brand/favicon.svg?no-inline";
import App from "./App";
import "./index.css";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <link rel="icon" type="image/svg+xml" href={favicon} />
    <App />
  </React.StrictMode>
);
