import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";

describe("Runs", () => {
  it("lists a running run with the ticket it works on", async () => {
    renderAt("/runs");

    const active = await screen.findByRole("region", { name: "Active" });

    expect(
      await within(active).findByRole("link", { name: "#147 Webhook delivery table" }),
    ).toBeInTheDocument();
  });

  it("shows what is left of the ticket's budget beside a running run", async () => {
    renderAt("/runs");
    const active = await screen.findByRole("region", { name: "Active" });

    const row = (
      await within(active).findByRole("link", { name: "#147 Webhook delivery table" })
    ).closest("tr");

    expect(row).toHaveTextContent("5.07");
  });

  it("gives a finished run its outcome", async () => {
    renderAt("/runs");

    const finished = await screen.findByRole("region", { name: "Finished today" });

    expect(await within(finished).findByText("request_changes")).toBeInTheDocument();
  });
});
