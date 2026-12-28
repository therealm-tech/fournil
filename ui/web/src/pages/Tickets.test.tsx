import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { sampleDataAs } from "../fake/data";

async function rowOf(title: string) {
  const link = await screen.findByRole("link", { name: title });
  const row = link.closest("tr");
  if (row === null) throw new Error(`${title} is not in a row`);
  return row;
}

function listed(): string[] {
  const table = screen.getByRole("region", { name: "Tickets" });
  return within(table)
    .getAllByRole("rowheader")
    .map((header) => within(header).getAllByRole("link")[0]?.textContent ?? "");
}

describe("Tickets", () => {
  it("lists the open tickets first of all", async () => {
    renderAt("/w/acme/tickets");

    await screen.findByRole("link", { name: "Webhook delivery table" });

    expect(screen.queryByRole("link", { name: "Rate limit headers" })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Gift cards" })).not.toBeInTheDocument();
  });

  it("keeps the tickets of the state picked", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme/tickets");
    await screen.findByRole("link", { name: "Webhook delivery table" });

    await user.click(screen.getByRole("button", { name: /^Merged/ }));

    await waitFor(() =>
      expect(listed()).toEqual(["Idempotency keys on payouts", "Rate limit headers"]),
    );
  });

  it("counts the tickets of each state, within the other filters", async () => {
    renderAt("/w/acme/tickets?profile=local");

    expect(await screen.findByRole("button", { name: "Open 1" })).toBeVisible();
    expect(await screen.findByRole("button", { name: "Merged 0" })).toBeVisible();
  });

  it("says so when no ticket matches", async () => {
    renderAt("/w/acme/tickets?q=nothing-like-it");

    expect(await screen.findByText("No ticket matches.")).toBeInTheDocument();
  });

  it("keeps the tickets of the profile picked", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme/tickets");
    await screen.findByRole("option", { name: "local" });

    await user.selectOptions(screen.getByRole("combobox", { name: "Profile" }), "local");

    await waitFor(() => expect(listed()).toEqual(["Paginate /orders"]));
  });

  it("keeps the tickets of the repositories picked", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme/tickets");
    await screen.findByRole("link", { name: "Webhook delivery table" });

    await user.click(screen.getByRole("combobox", { name: "Repositories" }));
    await user.click(screen.getByRole("checkbox", { name: "acme/web github.com" }));

    await waitFor(() =>
      expect(
        screen.queryByRole("link", { name: "Webhook delivery table" }),
      ).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("link", { name: "Refund button on the order page" })).toBeVisible();
  });

  it("shows a ticket's profile and its spend in tokens when it has no price", async () => {
    renderAt("/w/acme/tickets");

    const row = await rowOf("Paginate /orders");

    expect(row).toHaveTextContent("local");
    expect(row).toHaveTextContent("410K tokenspartialno price");
  });

  it("counts the runs with no price apart from the dollars", async () => {
    renderAt("/w/acme/tickets?state=closed");

    const row = await rowOf("Gift cards");

    expect(row).toHaveTextContent("$2.40 of $10+ 2 runs without a price");
  });

  it("shows the attempts against their limit", async () => {
    renderAt("/w/acme/tickets");

    const row = await rowOf("Webhook delivery table");

    expect(row).toHaveTextContent("defaults");
    expect(within(row).getAllByRole("cell").at(-1)).toHaveTextContent("2 / 4");
  });

  it("lists the tickets to a viewer", async () => {
    renderAt("/w/acme/tickets", sampleDataAs("viewer"));

    expect(await screen.findByRole("link", { name: "Webhook delivery table" })).toBeVisible();
    expect(screen.getByRole("link", { name: "Tickets" })).toHaveAttribute("aria-current", "page");
  });
});
