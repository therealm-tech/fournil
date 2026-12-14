import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { AppRoutes, createQueryClient, Providers } from "./app";
import { config } from "./config";
import { configureLogger } from "./log";
import "./styles.css";

async function start() {
  configureLogger(config.logLevel);
  if (import.meta.env.DEV && import.meta.env.MODE !== "proxy") {
    const { startFakeApi } = await import("./fake/browser");
    await startFakeApi();
  }
  const root = document.getElementById("root");
  if (root === null) throw new Error("index.html has no #root");
  createRoot(root).render(
    <StrictMode>
      <Providers client={createQueryClient()}>
        <BrowserRouter>
          <AppRoutes />
        </BrowserRouter>
      </Providers>
    </StrictMode>,
  );
}

void start();
