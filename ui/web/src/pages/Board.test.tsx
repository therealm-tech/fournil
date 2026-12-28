import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { FakeEventSource } from "../../test/event-source";
import { renderAt } from "../../test/render";
import { makeTicket, PROJECT, sampleData } from "../fake/data";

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
  it("lists each open ticket of the project with its state", async () => {
    renderAt("/w/acme");

    const row = await rowOf("Webhook delivery table");

    expect(within(row).getByText("Running")).toBeInTheDocument();
  });

  it("names the ticket a blocked one waits on, and for how long", async () => {
    renderAt("/w/acme");

    const row = await rowOf("Retry failed webhooks with backoff");

    await waitFor(() => expect(row).toHaveTextContent("Blockedby worker #147, for 2 d"));
  });

  it("calls a ticket blocked for too long stuck, among those in progress", async () => {
    renderAt("/w/acme");

    const table = await screen.findByRole("table", { name: "In progress" });

    const row = within(table).getByRole("link", { name: "Invoice PDF export" }).closest("tr");
    await waitFor(() => expect(row).toHaveTextContent("StuckBlocked for 8 d by worker #147"));
  });

  it("lists the tickets that wait their turn apart, the oldest ready first", async () => {
    renderAt("/w/acme");

    const table = await screen.findByRole("table", { name: "Up next" });

    expect(
      within(table)
        .getAllByRole("rowheader")
        .map((header) => within(header).getByRole("link").textContent),
    ).toEqual(["Retry failed webhooks with backoff", "Export orders as CSV"]);
  });

  it("says a ticket waits for a slot when its repository uses them all", async () => {
    const data = sampleData();
    for (const { settings } of data.repositories) if (settings) settings.concurrency = 1;

    renderAt("/w/acme", data);

    const row = await rowOf("Export orders as CSV");
    await waitFor(() => expect(row).toHaveTextContent("A slot in api"));
  });

  it("says a ticket waits for the next day once its budget's day is spent", async () => {
    const data = sampleData();
    for (const budget of Object.values(data.budgets).flat()) {
      budget.spentToday = { usd: 80, tokens: 1, unpricedRuns: 0, complete: true };
    }

    renderAt("/w/acme", data);

    const row = await rowOf("Export orders as CSV");
    await waitFor(() => expect(row).toHaveTextContent("Budget standard, spent for today"));
  });

  it("shows neither profile nor attempts for a ticket with two profile labels", async () => {
    renderAt("/w/acme");

    const row = await rowOf("Dark mode toggle");

    expect(within(row).getAllByText("—")).toHaveLength(2);
  });

  it("counts the tickets of each state", async () => {
    renderAt("/w/acme");

    const person = await screen.findByRole("button", { name: "Needs a person 5" });

    expect(person).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "All 13" })).toHaveAttribute("aria-pressed", "true");
  });

  it("keeps only the tickets of the state picked", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme");

    await user.click(await screen.findByRole("button", { name: "Build 3" }));

    const table = screen.getByRole("table", { name: "In progress" });
    expect(within(table).getAllByRole("row")).toHaveLength(4);
    expect(screen.queryByRole("table", { name: "Up next" })).not.toBeInTheDocument();
  });

  it("shows a ticket's spend in tokens when it has no price", async () => {
    renderAt("/w/acme");

    const row = await rowOf("Paginate /orders");

    expect(row).toHaveTextContent("local");
    expect(row).toHaveTextContent("410K tokenspartialno price");
  });

  it("says a ticket over its budget gets no other attempt", async () => {
    renderAt("/w/acme");

    const row = await rowOf("Bulk import of orders");

    expect(row).toHaveTextContent("Over budget: no next attempt");
    expect(row).toHaveTextContent("$3.60 of $3");
  });

  it("links to every ticket of the project", async () => {
    renderAt("/w/acme");

    const link = await screen.findByRole("link", { name: "All tickets, merged ones included" });

    expect(link).toHaveAttribute("href", `/w/acme/tickets?project=${PROJECT}&state=all`);
  });

  it("compares today's cost with no daily cap", async () => {
    renderAt("/w/acme");

    await screen.findByText("Cost today");

    expect(tile("Cost today")).not.toHaveTextContent(/daily/);
  });

  it("counts today's runs and the live ones", async () => {
    const data = sampleData();
    data.runs = data.runs.map((run) => ({ ...run, startedAt: new Date().toISOString() }));
    renderAt("/w/acme", data);

    await waitFor(() =>
      expect(tile("Runs today")).toHaveTextContent("Runs today42 live · 2 of 7 slots"),
    );
  });

  it("says how long the oldest ticket has waited on a person", async () => {
    renderAt("/w/acme");

    await screen.findByText("Cost today");

    await waitFor(() => expect(tile("Needs a person")).toHaveTextContent("5oldest 24"));
  });

  it("counts the tickets merged in the last 7 days and links to them", async () => {
    renderAt("/w/acme");

    const link = await screen.findByRole("link", { name: "See them" });

    expect(tile("Merged, last 7 days")).toHaveTextContent("Merged, last 7 days2");
    expect(link).toHaveAttribute("href", `/w/acme/tickets?project=${PROJECT}&state=merged`);
  });

  it("keeps only the picked repositories' tickets", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme");
    await screen.findByText("Webhook delivery table");

    await user.click(screen.getByRole("combobox", { name: "Repositories" }));
    await user.click(screen.getByRole("checkbox", { name: "acme/web github.com" }));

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

  it("leaves out the merged tickets", async () => {
    renderAt("/w/acme");

    await screen.findByText("Webhook delivery table");

    expect(screen.queryByText("Idempotency keys on payouts")).not.toBeInTheDocument();
  });

  it("says so when the project has no open ticket", async () => {
    const data = sampleData();
    data.tickets = data.tickets.filter((ticket) => ticket.state === "merged");

    renderAt("/w/acme", data);

    expect(await screen.findByText("No open ticket.")).toBeInTheDocument();
  });
});
