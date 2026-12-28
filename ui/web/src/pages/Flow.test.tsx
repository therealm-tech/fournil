import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { FakeEventSource } from "../../test/event-source";
import { renderAt } from "../../test/render";
import { runId, sampleData, ticketId } from "../fake/data";

function region(name: string) {
  return screen.getByRole("region", { name: new RegExp(`^${name}`) });
}

describe("Flow", () => {
  it("shows how many slots of a repository are in use", async () => {
    renderAt("/w/acme/flow");

    const web = await screen.findByRole("region", { name: "web github.com 0 of 2 slots in use" });

    expect(within(web).queryAllByRole("listitem")).toHaveLength(0);
  });

  it("shows a running ticket in a slot of its repository, linked to its run", async () => {
    renderAt("/w/acme/flow");

    const slot = await screen.findByRole("link", { name: /^#147 Webhook delivery table/ });

    expect(region("worker")).toHaveAccessibleName("worker github.com 1 of 2 slots in use");
    expect(slot).toHaveAttribute("href", `/w/acme/runs/${runId("7f3a2c")}`);
    expect(slot).toHaveTextContent("try 2/4 · $4.93 · 887.4K tokenspartial · 14 min · CI red");
  });

  it("names the ticket a blocked one waits on, in the queue", async () => {
    renderAt("/w/acme/flow");

    const blocked = await screen.findByRole("link", {
      name: /^#149 Retry failed webhooks with backoff blocked by #147/,
    });

    expect(blocked).toHaveClass("blocked");
    expect(blocked).toHaveAttribute(
      "href",
      `/w/acme/tickets/${encodeURIComponent(ticketId("worker", 149))}`,
    );
  });

  it("lists what waits on a person under A person decides", async () => {
    renderAt("/w/acme/flow");

    const person = await screen.findByRole("region", { name: "A person decides" });

    expect(
      within(person)
        .getAllByRole("link")
        .map((link) => link.textContent),
    ).toEqual([
      "#140 Order history filters To merge",
      "#152 Dark mode toggle Two profile labels",
      "#139 Move sessions to their own table Budget spent",
      "#145 Currency per customer 2\u00a0questions",
      "1 more on the board",
    ]);
  });

  it("sums up the project in tiles", async () => {
    renderAt("/w/acme/flow");

    await screen.findByRole("region", { name: "A person decides" });

    expect(
      ["In flight", "Slots busy", "Needs a person", "Merged"].map(
        (label) => screen.getByText(label, { selector: "dt" }).closest(".tile")?.textContent,
      ),
    ).toEqual(["In flight10", "Slots busy2 / 7", "Needs a person5", "Merged2"]);
  });

  it("counts the merged tickets, latest first", async () => {
    renderAt("/w/acme/flow");

    const merged = await screen.findByRole("region", { name: "Merged" });

    expect(merged).toHaveTextContent(/^5Merged2/);
    expect(
      within(merged)
        .getAllByRole("link")
        .map((link) => link.textContent),
    ).toEqual(["#142 Idempotency keys on payouts merged", "#132 Rate limit headers merged"]);
  });

  it("fills a free slot when the update stream reports an event", async () => {
    const data = sampleData();
    renderAt("/w/acme/flow", data);
    await screen.findByRole("region", { name: "web github.com 0 of 2 slots in use" });
    const refund = data.tickets.find((ticket) => ticket.id === ticketId("web", 146));
    if (refund === undefined) throw new Error("the sample data has no web#146");
    Object.assign(refund, { state: "running", activeRunId: runId("9d0e11") });

    FakeEventSource.current().send("event", data.events[0]);

    expect(
      await screen.findByRole(
        "region",
        { name: "web github.com 1 of 2 slots in use" },
        { timeout: 3000 },
      ),
    ).toHaveTextContent("#146 Refund button on the order page");
  });
});
