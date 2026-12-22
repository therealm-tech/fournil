import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { sampleData, sampleDataAs } from "../fake/data";

describe("Nav", () => {
  it("counts the tickets and the releases that need a person", async () => {
    renderAt("/w/acme/runs");

    expect(await screen.findByRole("link", { name: "Needs a person 4" })).toBeInTheDocument();
  });

  it("counts the live runs", async () => {
    renderAt("/w/acme/history");

    expect(await screen.findByRole("link", { name: /^Runs 2\slive$/ })).toBeInTheDocument();
  });

  it("shows no counter when nothing needs a person", async () => {
    const data = sampleData();
    data.tickets = data.tickets.map((ticket) => ({ ...ticket, attention: null }));
    data.releases = data.releases.filter((release) => release.state !== "awaiting_merge");
    renderAt("/w/acme/history", data);

    await screen.findByRole("link", { name: /^Runs 2\slive$/ });

    expect(screen.getByRole("link", { name: "Needs a person" })).toBeInTheDocument();
  });

  it("shows no counter when no run is going", async () => {
    const data = sampleData();
    data.runs = data.runs.map((run) => ({ ...run, end: run.end ?? "finished" }));
    renderAt("/w/acme/history", data);

    await screen.findByRole("link", { name: "Needs a person 4" });

    expect(screen.getByRole("link", { name: "Runs" })).toBeInTheDocument();
  });

  it("tags the project it shows", async () => {
    renderAt("/w/acme/history");

    expect(await screen.findByRole("link", { name: "Fournil shop" })).toBeInTheDocument();
  });

  it("lists the other workspaces and the way to create one", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme/history");
    await screen.findByRole("navigation", { name: "Main" });

    await user.click(screen.getByText("Switch workspace"));

    const others = screen.getByRole("list");
    expect(within(others).queryByRole("link", { name: /^Acme owner/ })).not.toBeInTheDocument();
    expect(within(others).getByRole("link", { name: "Acme Labs viewer" })).toHaveAttribute(
      "href",
      "/w/labs",
    );
    expect(within(others).getByRole("link", { name: "Create a workspace" })).toHaveAttribute(
      "href",
      "/workspaces/new",
    );
  });

  it("names the current workspace and the caller's role in it", async () => {
    renderAt("/w/labs/history");
    await screen.findByRole("navigation", { name: "Main" });

    const current = screen.getByText("Switch workspace").closest("summary");

    expect(current).toHaveTextContent(/Acme Labs viewer/);
  });

  it("offers the settings pages to an admin", async () => {
    renderAt("/w/acme/history", sampleDataAs("admin"));

    const settings = await screen.findByRole("navigation", { name: "Workspace" });

    expect(
      within(settings)
        .getAllByRole("link")
        .map((link) => link.textContent?.trim()),
    ).toEqual([
      "Members",
      "Repositories",
      "Forge connections",
      "Model providers",
      "Profiles",
      "Budget",
      "Settings",
    ]);
  });

  it("offers a member the budget alone of the settings pages", async () => {
    renderAt("/w/acme/history", sampleDataAs("member"));

    const settings = await screen.findByRole("navigation", { name: "Workspace" });

    expect(
      within(settings)
        .getAllByRole("link")
        .map((link) => link.textContent?.trim()),
    ).toEqual(["Budget"]);
  });

  it("hides the messages from a viewer", async () => {
    renderAt("/w/acme/history", sampleDataAs("viewer"));

    const main = await screen.findByRole("navigation", { name: "Main" });

    expect(within(main).queryByRole("link", { name: "Messages" })).not.toBeInTheDocument();
  });
});
