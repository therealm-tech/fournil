import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { FakeEventSource } from "../../test/event-source";
import { renderAt } from "../../test/render";
import { makeTicket, sampleData } from "../fake/data";

async function rowOf(title: string) {
  const link = await screen.findByRole("link", { name: title });
  const row = link.closest("tr");
  if (row === null) throw new Error(`${title} is not in a row`);
  return row;
}

function tile(label: string) {
  const term = screen.getByText(label, { selector: "dt" });
  const tile = term.closest(".tile");
  if (tile === null) throw new Error(`${label} is not a tile`);
  return tile;
}

describe("Board", () => {
  it("lists each ticket of the open milestone with its state", async () => {
    renderAt("/w/acme");

    const row = await rowOf("Webhook delivery table");

    expect(within(row).getByText("Running")).toBeInTheDocument();
  });

  it("marks a milestone cost as partial while a run it counts goes on", async () => {
    renderAt("/w/acme");

    await screen.findByText("Milestone spend");

    expect(tile("Milestone spend")).toHaveTextContent("$64.10 · 11.5M tokenspartial");
  });

  it("names the ticket a blocked one waits on by its issue number", async () => {
    renderAt("/w/acme");

    const row = await rowOf("Retry failed webhooks with backoff");

    await waitFor(() => expect(row).toHaveTextContent("by #147"));
  });

  it("counts the tickets of each state", async () => {
    renderAt("/w/acme");

    const person = await screen.findByRole("button", { name: "Needs a person 3" });

    expect(person).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "All 11" })).toHaveAttribute("aria-pressed", "true");
  });

  it("keeps only the tickets of the state picked", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme");

    await user.click(await screen.findByRole("button", { name: "Build 2" }));

    const table = screen.getByRole("region", { name: "Tickets" });
    expect(within(table).getAllByRole("row")).toHaveLength(3);
    expect(within(table).queryByText("Currency per customer")).not.toBeInTheDocument();
  });

  it("shows each ticket's profile and spend against its budget, as the Tickets page does", async () => {
    renderAt("/w/acme");

    const row = await rowOf("Paginate /orders");

    expect(row).toHaveTextContent("local");
    expect(row).toHaveTextContent("410K tokens / 2M tokens");
  });

  it("links to every ticket of the project", async () => {
    renderAt("/w/acme");

    const link = await screen.findByRole("link", { name: "All tickets" });

    expect(link).toHaveAttribute("href", "/w/acme/tickets?project=shop");
  });

  it("compares today's cost with no daily cap", async () => {
    renderAt("/w/acme");

    await screen.findByText("Milestone spend");

    expect(tile("Cost today")).not.toHaveTextContent(/daily/);
  });

  it("shows the milestone's spend with no cap", async () => {
    renderAt("/w/acme");

    await screen.findByText("Milestone spend");

    expect(tile("Milestone spend").textContent).toBe(
      "Milestone spend$64.10 · 11.5M\u00a0tokenspartial",
    );
  });

  it("counts today's runs and the live ones", async () => {
    const data = sampleData();
    data.runs = data.runs.map((run) => ({ ...run, startedAt: new Date().toISOString() }));
    renderAt("/w/acme", data);

    await waitFor(() => expect(tile("Runs today")).toHaveTextContent("Runs today42 live"));
  });

  it("says how long the oldest ticket has waited on a person", async () => {
    renderAt("/w/acme");

    await screen.findByText("Milestone spend");

    await waitFor(() => expect(tile("Needs a person")).toHaveTextContent("3oldest 17"));
  });

  it("shows each repository's slots in use", async () => {
    renderAt("/w/acme");

    const slots = await screen.findByRole("region", { name: /^Slots/ });

    await waitFor(() => expect(slots).toHaveTextContent("Slots 2 / 7api1/3web0/2"));
  });

  it("keeps only the picked repositories' tickets", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme");
    await screen.findByText("Webhook delivery table");

    await user.click(screen.getByRole("combobox", { name: "Repositories" }));
    await user.click(screen.getByRole("checkbox", { name: "acme/web github" }));

    await waitFor(() =>
      expect(screen.queryByText("Webhook delivery table")).not.toBeInTheDocument(),
    );
    expect(screen.getByText("Refund button on the order page")).toBeInTheDocument();
  });

  it("refetches the columns when the update stream reports an event", async () => {
    const data = sampleData();
    renderAt("/w/acme", data);
    await screen.findByText("Webhook delivery table");
    data.tickets.push(makeTicket("web", 160, "Dark mode for settings", { state: "ready" }));

    FakeEventSource.current().send("event", data.events[0]);

    expect(
      await screen.findByText("Dark mode for settings", {}, { timeout: 3000 }),
    ).toBeInTheDocument();
  });

  it("links an admin to the profiles when the defaults lack a model", async () => {
    const data = sampleData();
    for (const project of data.projects) project.defaultModels = false;

    renderAt("/w/acme", data);

    const link = await screen.findByRole("link", { name: "Set them in Profiles" });
    expect(link).toHaveAttribute("href", "/w/acme/profiles");
  });

  it("tells a member who may set the default models", async () => {
    const data = sampleData();
    for (const project of data.projects) project.defaultModels = false;
    for (const workspace of data.workspaces) workspace.role = "member";

    renderAt("/w/acme", data);

    expect(await screen.findByRole("status")).toHaveTextContent(
      "Fournil starts no work until an owner or admin sets the default models.",
    );
  });

  it("shows no notice while the defaults set every model", async () => {
    renderAt("/w/acme");

    await screen.findByText("Webhook delivery table");

    expect(screen.queryByText(/starts no work/)).not.toBeInTheDocument();
  });

  it("says so when the project has no open milestone and no release on its way", async () => {
    const data = sampleData();
    data.milestones = data.milestones.filter((milestone) => milestone.state === "closed");
    data.releases = data.releases.filter((release) => release.state === "published");

    renderAt("/w/acme", data);

    expect(await screen.findByText("No open milestone in shop.")).toBeInTheDocument();
  });

  it("shows the release waiting for its merge when no milestone is open", async () => {
    const data = sampleData();
    data.milestones = data.milestones.filter((milestone) => milestone.state === "closed");

    renderAt("/w/acme", data);

    const release = await screen.findByRole("region", { name: "0.3.2 in api on github" });
    expect(within(release).getByText("to merge")).toBeInTheDocument();
    expect(within(release).getByRole("link", { name: /pull request #214/ })).toHaveAttribute(
      "href",
      "https://github.com/acme/api/pull/214",
    );
  });
});
