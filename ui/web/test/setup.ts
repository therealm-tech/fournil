import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { setupServer } from "msw/node";
import { afterAll, afterEach, beforeAll, vi } from "vitest";
import { resetAuth } from "../src/api/auth";
import { sampleData } from "../src/fake/data";
import { createHandlers } from "../src/fake/handlers";
import { FakeEventSource } from "./event-source";

export const server = setupServer(...createHandlers(sampleData()));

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
