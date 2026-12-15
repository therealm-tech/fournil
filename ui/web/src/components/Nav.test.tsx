import { screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { sampleData } from "../fake/data";

describe("Nav", () => {
  it("counts the tickets and the releases that need a person", async () => {
    renderAt("/runs");

    expect(await screen.findByRole("link", { name: "Needs a person 4" })).toBeInTheDocument();
  });

  it("counts the live runs", async () => {
    renderAt("/history");

    expect(await screen.findByRole("link", { name: /^Runs 2\slive$/ })).toBeInTheDocument();
  });

  it("shows no counter when nothing needs a person", async () => {
    const data = sampleData();
    data.tickets = data.tickets.map((ticket) => ({ ...ticket, attention: null }));
    data.releases = data.releases.filter((release) => release.state !== "awaiting_merge");
    renderAt("/history", data);

    await screen.findByRole("link", { name: /^Runs 2\slive$/ });

    expect(screen.getByRole("link", { name: "Needs a person" })).toBeInTheDocument();
  });

  it("shows no counter when no run is going", async () => {
    const data = sampleData();
    data.runs = data.runs.map((run) => ({ ...run, end: run.end ?? "finished" }));
    renderAt("/history", data);

    await screen.findByRole("link", { name: "Needs a person 4" });

    expect(screen.getByRole("link", { name: "Runs" })).toBeInTheDocument();
  });

  it("tags the project it shows", async () => {
    renderAt("/history");

    expect(await screen.findByRole("link", { name: "Fournil shop" })).toBeInTheDocument();
  });
});
