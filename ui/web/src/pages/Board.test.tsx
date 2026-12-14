import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { FakeEventSource } from "../../test/event-source";
import { renderAt } from "../../test/render";
import { makeTicket, sampleData } from "../fake/data";

function column(name: string) {
  return screen.getByRole("region", { name: new RegExp(`^${name}`) });
}

describe("Board", () => {
  it("shows each ticket of the open milestone in the column of its state", async () => {
    renderAt("/");

    const card = await screen.findByText("Webhook delivery table");

    expect(within(column("Running")).getByText("Webhook delivery table")).toBe(card);
  });

  it("marks a milestone cost as partial while a run it counts goes on", async () => {
    renderAt("/");

    const stat = await screen.findByText("Estimated cost of 0.4.0");

    expect(stat.closest(".stat")).toHaveTextContent("$64.10partial");
  });

  it("names the ticket a blocked one waits on by its issue number", async () => {
    renderAt("/");

    const card = await screen.findByText("Retry failed webhooks with backoff");

    await waitFor(() => expect(card.closest("a")).toHaveTextContent("needs #147"));
  });

  it("keeps only the picked repositories' tickets", async () => {
    const user = userEvent.setup();
    renderAt("/");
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
    renderAt("/", data);
    await screen.findByText("Webhook delivery table");
    data.tickets.push(makeTicket("web", 160, "Dark mode for settings", { state: "ready" }));

    FakeEventSource.current().send("event", data.events[0]);

    expect(
      await screen.findByText("Dark mode for settings", {}, { timeout: 3000 }),
    ).toBeInTheDocument();
  });

  it("says so when the project has no open milestone and no release on its way", async () => {
    const data = sampleData();
    data.milestones = data.milestones.filter((milestone) => milestone.state === "closed");
    data.releases = data.releases.filter((release) => release.state === "published");

    renderAt("/", data);

    expect(await screen.findByText("No open milestone in shop.")).toBeInTheDocument();
  });

  it("shows the release waiting for its merge when no milestone is open", async () => {
    const data = sampleData();
    data.milestones = data.milestones.filter((milestone) => milestone.state === "closed");

    renderAt("/", data);

    const release = await screen.findByRole("region", { name: "0.3.2 in api on github" });
    expect(within(release).getByText("to merge")).toBeInTheDocument();
    expect(within(release).getByRole("link", { name: /pull request #214/ })).toHaveAttribute(
      "href",
      "https://github.com/acme/api/pull/214",
    );
  });
});
