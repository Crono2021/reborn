import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./index.css";
import "./lib/i18n";

if (import.meta.env.DEV && import.meta.env.VITE_MOCK === "1") {
  (await import("./lib/mock")).installMocks();
}

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
