import { render } from "@testing-library/react";
import type { ReactNode } from "react";
import { BrowserRouter, MemoryRouter } from "react-router";
import { AppRoutes, createQueryClient, Providers } from "../src/app";
import type { FakeData } from "../src/fake/data";
import { createHandlers } from "../src/fake/handlers";
import { server } from "./setup";

function renderIn(router: (routes: ReactNode) => ReactNode, data?: FakeData) {
  if (data) server.use(...createHandlers(data));
  const client = createQueryClient();
  client.setDefaultOptions({ queries: { ...client.getDefaultOptions().queries, retry: false } });
  return render(<Providers client={client}>{router(<AppRoutes />)}</Providers>);
}

/** Renders the whole UI at `path`, against the sample data or the given one. */
export function renderAt(path: string, data?: FakeData) {
  return renderIn((routes) => <MemoryRouter initialEntries={[path]}>{routes}</MemoryRouter>, data);
}

/** Renders the whole UI on the window's own history, opened at `path` with nothing before it. */
export function renderInBrowserAt(path: string, data?: FakeData) {
  window.history.replaceState(null, "", path);
  return renderIn((routes) => <BrowserRouter>{routes}</BrowserRouter>, data);
}
