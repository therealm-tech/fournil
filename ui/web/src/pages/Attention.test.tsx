import { screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { makeTicket, minutesAgo, sampleData, sampleDataAs } from "../fake/data";

async function rowOf(title: string) {
  const link = await screen.findByRole("link", { name: title });
  const row = link.closest("tr");
  if (row === null) throw new Error(`${title} is not in a row`);
  return row;
}

describe("Attention", () => {
  it("lists an agent's questions, to answer on the issue", async () => {
    renderAt("/w/acme/attention");

    const row = await rowOf("Currency per customer");

    expect(row).toHaveTextContent(/Do existing orders keep their currency/);
    expect(within(row).getByRole("link", { name: "Answer on the issue" })).toHaveAttribute(
      "href",
      "https://github.com/acme/api/issues/145",
    );
  });

  it("shows why Fournil stopped on a ticket", async () => {
    renderAt("/w/acme/attention");

    const row = await rowOf("Move sessions to their own table");

    expect(row).toHaveTextContent("StoppedBudget spent: $10.00 of $10.00");
    expect(within(row).getByRole("link", { name: "Fix on the issue" })).toBeInTheDocument();
  });

  it("tells a viewer why Fournil stopped by its code alone", async () => {
    renderAt("/w/acme/attention", sampleDataAs("viewer"));

    const row = await rowOf("Dark mode toggle");

    expect(row).toHaveTextContent("StoppedTwo profile labels");
    expect(row).not.toHaveTextContent("keep one");
  });

  it("links a pull request waiting for a merge to the forge", async () => {
    renderAt("/w/acme/attention");

    const row = await rowOf("Order history filters");

    expect(within(row).getByRole("link", { name: "Open pull request #203" })).toHaveAttribute(
      "href",
      "https://github.com/acme/web/pull/203",
    );
  });

  it("opens the ticket a stuck one waits on", async () => {
    renderAt("/w/acme/attention");

    const row = await rowOf("Invoice PDF export");

    await waitFor(() =>
      expect(within(row).getByRole("link", { name: "Open worker #147" })).toHaveAttribute(
        "href",
        "https://github.com/acme/worker/issues/147",
      ),
    );
  });

  it("says so when no ticket needs a person", async () => {
    const data = sampleData();
    data.tickets = [];

    renderAt("/w/acme/attention", data);

    expect(await screen.findByText("No ticket needs a person.")).toBeInTheDocument();
  });

  it("shows a question as text, never as markup", async () => {
    const data = sampleData();
    data.tickets = [
      makeTicket("api", 170, "Hostile", {
        state: "waiting-user",
        attention: {
          reason: "questions",
          questions: ['<img src="x" onerror="alert(1)">'],
          detail: null,
          since: minutesAgo(5),
          reminderAt: null,
        },
      }),
    ];

    const { container } = renderAt("/w/acme/attention", data);

    expect(await screen.findByText('<img src="x" onerror="alert(1)">')).toBeInTheDocument();
    expect(container.querySelector("img")).toBeNull();
  });
});
