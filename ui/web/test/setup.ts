import "@testing-library/jest-dom/vitest";
import { cleanup, configure } from "@testing-library/react";
import { setupServer } from "msw/node";
import { afterAll, afterEach, beforeAll, vi } from "vitest";
import { resetAuth } from "../src/api/auth";
import { sampleData } from "../src/fake/data";
import { createHandlers } from "../src/fake/handlers";
import { FakeEventSource } from "./event-source";

export const server = setupServer(...createHandlers(sampleData()));

// Six suites at once on 10 cores stretch a single wait past 5 s, far over the default of 1 s.
configure({ asyncUtilTimeout: 10_000 });

beforeAll(() => {
  server.listen({ onUnhandledFrame: "error" });
  vi.stubGlobal("EventSource", FakeEventSource);
});

afterEach(() => {
  cleanup();
  server.resetHandlers(...createHandlers(sampleData()));
  window.localStorage.clear();
  window.sessionStorage.clear();
  FakeEventSource.instances = [];
  resetAuth();
  window.history.replaceState(null, "", "/");
});

afterAll(() => {
  server.close();
  vi.unstubAllGlobals();
});
