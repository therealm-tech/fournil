import { screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";

describe("History", () => {
  it("lists the events newest first", async () => {
    renderAt("/w/acme/history");

    await screen.findByText("message.posted");

    const types = screen
      .getAllByRole<HTMLTableRowElement>("row")
      .slice(1)
      .map((row) => row.cells[1]?.textContent);
    expect(types).toEqual([
      "message.posted",
      "run.started",
      "pull_request.opened",
      "ticket.escalated",
    ]);
  });

  it("keeps the events that need a person when that kind is picked", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme/history");
    await screen.findByText("message.posted");

    await user.selectOptions(screen.getByLabelText("Event"), "Needs a person");

    expect(await screen.findByText("Handed to a person")).toBeInTheDocument();
    expect(screen.queryByText("message.posted")).not.toBeInTheDocument();
  });

  it("reads its filters from the address", async () => {
    renderAt("/w/acme/history?event=runs");

    expect(await screen.findByText("run.started")).toBeInTheDocument();
    expect(screen.getAllByRole("row")).toHaveLength(2);
  });
});
