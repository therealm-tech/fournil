import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { sampleDataAs } from "../fake/data";

function sentences(): (string | null | undefined)[] {
  return screen
    .getAllByRole<HTMLTableRowElement>("row")
    .slice(1)
    .map((row) => row.cells[1]?.querySelector("span")?.textContent);
}

describe("History", () => {
  it("tells the events newest first", async () => {
    renderAt("/w/acme/history");

    await screen.findByText("Message posted");

    expect(sentences()).toEqual([
      "Message posted",
      "Author run started, resumed",
      "Pull request #212 opened",
      "Handed to a person",
    ]);
  });

  it("names the ticket of an event by its repository and number", async () => {
    renderAt("/w/acme/history?event=attention");

    expect(await screen.findByRole("link", { name: "api #139" })).toBeInTheDocument();
  });

  it("keeps the events that need a person when that kind is picked", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme/history");
    await screen.findByText("Message posted");

    await user.click(screen.getByRole("button", { name: "Needs a person" }));

    await waitFor(() => expect(sentences()).toEqual(["Handed to a person"]));
  });

  it("reads its filters from the address", async () => {
    renderAt("/w/acme/history?event=runs");

    await waitFor(() => expect(sentences()).toEqual(["Author run started, resumed"]));
  });

  it("shows every event when the address names no known kind", async () => {
    renderAt("/w/acme/history?event=constructor");

    await screen.findByText("Message posted");

    expect(sentences()).toHaveLength(4);
  });

  it("offers no messages to a viewer, who does not read them", async () => {
    renderAt("/w/acme/history", sampleDataAs("viewer"));

    await screen.findByRole("button", { name: "Runs" });

    expect(screen.queryByRole("button", { name: "Messages" })).not.toBeInTheDocument();
  });
});
