import { render } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { AppRoutes, createQueryClient, Providers } from "../src/app";
import type { FakeData } from "../src/fake/data";
import { createHandlers } from "../src/fake/handlers";
import { server } from "./setup";

/** Renders the whole UI at `path`, against the sample data or the given one. */
export function renderAt(path: string, data?: FakeData) {
  if (data) server.use(...createHandlers(data));
  const client = createQueryClient();
  client.setDefaultOptions({ queries: { ...client.getDefaultOptions().queries, retry: false } });
  return render(
    <Providers client={client}>
      <MemoryRouter initialEntries={[path]}>
        <AppRoutes />
      </MemoryRouter>
    </Providers>,
  );
}
