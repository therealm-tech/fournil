import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { ticketId } from "../fake/data";

const WEBHOOK = `/w/acme/tickets/${encodeURIComponent(ticketId("worker", 147))}`;

describe("Ticket", () => {
  it("tells the ticket's history from its events", async () => {
    renderAt(WEBHOOK);

    const history = await screen.findByRole("region", { name: "History" });

    expect(await within(history).findByText("Pull request #212 opened")).toBeInTheDocument();
  });

  it("links to its issue and pull request on the forge", async () => {
    renderAt(WEBHOOK);

    const issue = await screen.findByRole("link", { name: "Issue #147" });

    expect(issue).toHaveAttribute("href", "https://github.com/acme/worker/issues/147");
    expect(screen.getByRole("link", { name: "Pull request #212" })).toHaveAttribute(
      "href",
      "https://github.com/acme/worker/pull/212",
    );
  });

  it("lists its runs with their outcome", async () => {
    renderAt(WEBHOOK);

    const runs = await screen.findByRole("region", { name: "Runs" });

    expect(await within(runs).findByText(/running/)).toBeInTheDocument();
    expect(within(runs).getByText(/done/)).toBeInTheDocument();
  });
});
