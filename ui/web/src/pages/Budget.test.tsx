import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { sampleData, sampleDataAs } from "../fake/data";

const BUDGET = "/w/acme/budget";

async function row(name: string) {
  const header = await screen.findByRole("rowheader", { name: new RegExp(`^${name}`) });
  const found = header.closest("tr");
  if (found === null) throw new Error(`no row for ${name}`);
  return within(found);
}

describe("Budget", () => {
  it("shows a viewer the budget of the defaults and of each profile", async () => {
    renderAt(BUDGET, sampleDataAs("viewer"));

    const defaults = await row("defaults");

    expect(defaults.getAllByRole("cell").map((cell) => cell.textContent)).toEqual([
      "Dollars",
      "$10",
      "4",
      "$80",
      "—",
      "$5",
    ]);
    expect((await row("local")).getAllByRole("cell")[1]).toHaveTextContent("2M tokens");
    expect(screen.queryByRole("link", { name: "Edit on Profiles" })).not.toBeInTheDocument();
  });

  it("sends owners and admins to Profiles to change it", async () => {
    renderAt(BUDGET, sampleDataAs("admin"));

    expect(await screen.findByRole("link", { name: "Edit on Profiles" })).toHaveAttribute(
      "href",
      "/w/acme/profiles",
    );
  });

  it("says why a profile counts tokens", async () => {
    renderAt(BUDGET, sampleDataAs("member"));

    const local = await row("local");

    expect(
      local.getByText("Can't count dollars: acme-llm · qwen3-coder-30b has no price."),
    ).toBeInTheDocument();
  });

  it("says when nothing is set", async () => {
    const data = sampleData();
    data.defaults = {};
    data.profiles = {};
    renderAt(BUDGET, data);

    expect(await screen.findByText("No budget set.")).toBeInTheDocument();
  });
});
