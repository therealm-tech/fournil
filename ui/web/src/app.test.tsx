import { screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { FakeEventSource } from "../test/event-source";
import { renderAt, renderInBrowserAt } from "../test/render";
import { PROJECT, sampleData } from "./fake/data";
import { rememberWorkspace } from "./workspace";

describe("App", () => {
  it("keeps the project in the navigation's links", async () => {
    renderAt(`/w/acme/runs?project=${PROJECT}`);

    const history = await screen.findByRole("link", { name: "History" });

    expect(history).toHaveAttribute("href", `/w/acme/history?project=${PROJECT}`);
  });

  it("says when an address leads nowhere", async () => {
    renderAt("/w/acme/nowhere");

    expect(await screen.findByRole("heading", { name: "Not found" })).toBeInTheDocument();
  });

  it("opens the workspace used last", async () => {
    rememberWorkspace("labs");

    renderInBrowserAt("/");

    await waitFor(() => expect(window.location.pathname).toBe("/w/labs"));
  });

  it("opens the first workspace when none was used yet", async () => {
    renderInBrowserAt("/");

    await waitFor(() => expect(window.location.pathname).toBe("/w/acme"));
  });

  it("skips a remembered workspace the account is no longer in", async () => {
    rememberWorkspace("gone");

    renderInBrowserAt("/");

    await waitFor(() => expect(window.location.pathname).toBe("/w/acme"));
  });

  it("asks for a first workspace when the account has none", async () => {
    const data = sampleData();
    data.workspaces = [];

    renderAt("/", data);

    expect(await screen.findByRole("heading", { name: "New workspace" })).toBeInTheDocument();
  });

  it("sends an address from before workspaces to the workspace", async () => {
    renderInBrowserAt("/runs");

    await waitFor(() => expect(window.location.pathname).toBe("/w/acme"));
  });

  it("replaces an earlier slug with the current one, in place", async () => {
    renderInBrowserAt(`/w/acme-old/runs?project=${PROJECT}`);

    await waitFor(() => expect(window.location.pathname).toBe("/w/acme/runs"));
    expect(window.location.search).toBe(`?project=${PROJECT}`);
    expect(window.history.state.idx).toBe(0);
  });

  it("says a workspace is not found, the same whether it exists or not", async () => {
    renderAt("/w/someone-elses/runs");

    expect(await screen.findByRole("heading", { name: "Workspace not found" })).toBeInTheDocument();
  });

  it("follows the update stream of the workspace it shows", async () => {
    renderAt("/w/labs/runs");

    await waitFor(() =>
      expect(FakeEventSource.current().url).toBe("/api/v1/workspaces/labs/updates"),
    );
  });
});
