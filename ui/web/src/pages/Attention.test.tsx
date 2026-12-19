import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { makeTicket, minutesAgo, sampleData } from "../fake/data";

describe("Attention", () => {
  it("lists an agent's questions under the questions waiting for an answer", async () => {
    renderAt("/w/acme/attention");

    const section = await screen.findByRole("region", { name: "Questions" });

    expect(within(section).getByText(/Do existing orders keep their currency/)).toBeInTheDocument();
  });

  it("shows why fournil stopped on a ticket", async () => {
    renderAt("/w/acme/attention");

    const section = await screen.findByRole("region", { name: "Stopped" });

    expect(within(section).getByText("Budget spent")).toBeInTheDocument();
  });

  it("links a pull request waiting for a merge to the forge", async () => {
    renderAt("/w/acme/attention");

    const section = await screen.findByRole("region", { name: "To merge" });

    expect(within(section).getByRole("link", { name: /#203/ })).toHaveAttribute(
      "href",
      "https://github.com/acme/web/pull/203",
    );
  });

  it("lists a release pull request to merge with where its note comes from", async () => {
    renderAt("/w/acme/attention");

    const section = await screen.findByRole("region", { name: "To merge" });

    const link = within(section).getByRole("link", { name: "#214 release 0.3.2" });
    expect(link).toHaveAttribute("href", "https://github.com/acme/api/pull/214");
    expect(link.closest("td")).toHaveTextContent("Note by the releaser");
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
