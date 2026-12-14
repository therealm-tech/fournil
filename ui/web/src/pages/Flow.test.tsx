import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { FakeEventSource } from "../../test/event-source";
import { renderAt } from "../../test/render";
import { runId, sampleData, ticketId } from "../fake/data";

function region(name: string) {
  return screen.getByRole("region", { name: new RegExp(`^${name}`) });
}

describe("Flow", () => {
  it("leaves a free slot for each one a repository's running tickets leave", async () => {
    renderAt("/flow");

    const web = await screen.findByRole("region", { name: "web github 0 of 2 in use" });

    expect(within(web).getAllByText("Free slot")).toHaveLength(2);
  });

  it("shows a running ticket in a slot of its repository, linked to its run", async () => {
    renderAt("/flow");

    const slot = await screen.findByText("#147 Webhook delivery table");

    expect(within(region("worker")).getByText("Free slot")).toBeInTheDocument();
    expect(slot.closest("a")).toHaveAttribute("href", `/runs/${runId("7f3a2c")}`);
    expect(slot.closest("a")).toHaveTextContent("attempt 2/4 · $4.93partial");
  });

  it("names the ticket a blocked one waits on, in the queue", async () => {
    renderAt("/flow");

    const blocked = await screen.findByRole("link", { name: /^#149 blocked by #147/ });

    expect(blocked).toHaveClass("blocked");
    expect(blocked).toHaveAttribute(
      "href",
      `/tickets/${encodeURIComponent(ticketId("worker", 149))}`,
    );
  });

  it("lists what waits on a person under A person decides", async () => {
    renderAt("/flow");

    const person = await screen.findByRole("region", { name: "A person decides" });

    expect(
      within(person)
        .getAllByRole("link")
        .map((link) => link.textContent),
    ).toEqual([
      "#140 awaiting-mergeweb github",
      "#139 needs-humanapi github",
      "#145 waiting-userapi github",
    ]);
  });

  it("counts the merged tickets of the milestone against its total", async () => {
    renderAt("/flow");

    const merged = await screen.findByRole("region", { name: "Merged" });

    expect(merged).toHaveTextContent("1 of 11");
    expect(merged).toHaveTextContent("0.4.0 ships at 11");
  });

  it("fills a free slot when the update stream reports an event", async () => {
    const data = sampleData();
    renderAt("/flow", data);
    await screen.findByRole("region", { name: "web github 0 of 2 in use" });
    const refund = data.tickets.find((ticket) => ticket.id === ticketId("web", 146));
    if (refund === undefined) throw new Error("the sample data has no web#146");
    Object.assign(refund, { state: "running", activeRunId: runId("9d0e11") });

    FakeEventSource.current().send("event", data.events[0]);

    expect(
      await screen.findByRole("region", { name: "web github 1 of 2 in use" }, { timeout: 3000 }),
    ).toHaveTextContent("#146 Refund button on the order page");
  });

  it("shows the release waiting for its merge when no milestone is open", async () => {
    const data = sampleData();
    data.milestones = data.milestones.filter((milestone) => milestone.state === "closed");

    renderAt("/flow", data);

    const release = await screen.findByRole("region", { name: "0.3.2 in api on github" });
    expect(within(release).getByText("to merge")).toBeInTheDocument();
  });
});
