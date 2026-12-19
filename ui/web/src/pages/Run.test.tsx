import { act, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { FakeEventSource } from "../../test/event-source";
import { renderAt } from "../../test/render";
import { runId, sampleData, sampleDataAs } from "../fake/data";

const RUNNING = runId("7f3a2c");

describe("Run", () => {
  it("shows the transcript recorded so far", async () => {
    renderAt(`/w/acme/runs/${RUNNING}`);

    expect(await screen.findByText("CI failed on pull request #212.")).toBeInTheDocument();
  });

  it("follows the run's transcript on the update stream", async () => {
    renderAt(`/w/acme/runs/${RUNNING}`);
    await screen.findByText("CI failed on pull request #212.");
    await waitFor(() => expect(FakeEventSource.current().url).toContain("runId="));

    act(() => {
      FakeEventSource.current().send("transcript", {
        runId: RUNNING,
        entry: {
          index: 3,
          kind: "agent",
          tool: null,
          text: "Running the whole suite.",
          detail: null,
          at: null,
        },
      });
    });

    expect(await screen.findByText("Running the whole suite.")).toBeInTheDocument();
  });

  it("shows a transcript as text, never as markup", async () => {
    const data = sampleData();
    data.transcripts[RUNNING] = [
      {
        index: 0,
        kind: "agent",
        tool: null,
        text: "<script>alert(1)</script>",
        detail: null,
        at: null,
      },
    ];

    const { container } = renderAt(`/w/acme/runs/${RUNNING}`, data);

    expect(await screen.findByText("<script>alert(1)</script>")).toBeInTheDocument();
    expect(container.querySelector("script")).toBeNull();
  });

  it("marks the run's cost as partial while it runs", async () => {
    renderAt(`/w/acme/runs/${RUNNING}`);

    const cost = await screen.findByRole("region", { name: "Estimated cost" });

    expect(cost).toHaveTextContent("$2.31 · 415.8K tokenspartial");
  });

  it("keeps the transcript from a viewer, and shows the run's details", async () => {
    renderAt(`/w/acme/runs/${RUNNING}`, sampleDataAs("viewer"));

    const reserved = await screen.findByText("The transcript is reserved for members.");

    expect(reserved).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Details" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Messages" })).not.toBeInTheDocument();
  });
});
