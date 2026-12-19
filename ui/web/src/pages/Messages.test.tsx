import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { runId } from "../fake/data";

function rows() {
  return screen.getAllByRole("row").slice(1);
}

describe("Messages", () => {
  it("says which messages no run has read yet", async () => {
    renderAt("/w/acme/messages");

    const message = await screen.findByText("deliveries.attempts now counts the first failure.");

    expect(message.closest("tr")).toHaveTextContent("Not delivered yet");
  });

  it("keeps the messages a picked run sent or read", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme/messages");
    await screen.findByText("GET /orders: page size defaults to 20, capped at 100.");
    const posted = screen
      .getByText("GET /orders: page size defaults to 20, capped at 100.")
      .closest("tr");
    if (posted === null) throw new Error("no row");

    await user.click(within(posted).getByRole("button", { name: runId("7f3a2c").slice(-8) }));

    await waitFor(() =>
      expect(screen.getByRole("button", { name: /Remove filter Run/ })).toBeInTheDocument(),
    );
    expect(rows()).toHaveLength(2);
  });

  it("marks what a picked run received apart from what it sent", async () => {
    renderAt(`/w/acme/messages?runId=${runId("7f3a2c")}`);

    const received = await screen.findByText(
      "GET /orders: page size defaults to 20, capped at 100.",
    );

    expect(within(received.closest("tr") as HTMLElement).getByText("received")).toBeInTheDocument();
  });

  it("drops every filter when they are cleared", async () => {
    const user = userEvent.setup();
    renderAt(`/w/acme/messages?runId=${runId("2c9e41")}&direction=sent`);
    await screen.findByText("1 message");

    await user.click(screen.getByRole("button", { name: "Clear filters" }));

    expect(await screen.findByText("2 messages")).toBeInTheDocument();
  });

  it("shows a message as text, never as markup", async () => {
    renderAt("/w/acme/messages");

    const message = await screen.findByText("deliveries.attempts now counts the first failure.");

    expect(message.tagName).toBe("P");
    expect(message.children).toHaveLength(0);
  });
});
