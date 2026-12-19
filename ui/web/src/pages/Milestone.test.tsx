import { screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";

describe("Milestone", () => {
  it("lists a closed milestone's tickets with what they cost", async () => {
    renderAt("/w/acme/projects/shop/milestones/0.3.1");

    const ticket = await screen.findByRole("link", { name: "#132 Rate limit headers" });

    expect(ticket.closest("tr")).toHaveTextContent("14.75");
  });

  it("sums the attempts and costs of its tickets", async () => {
    renderAt("/w/acme/projects/shop/milestones/0.3.1");

    const total = await screen.findByRole("rowheader", { name: "Total" });

    expect(total.closest("tr")).toHaveTextContent("Total214.75");
  });
});
