import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { ACME, sampleData, sampleDataAs } from "../fake/data";

const BUDGET = "/w/acme/budget";

async function row(name: string) {
  const budgets = await screen.findByRole("region", { name: "Budgets" });
  const header = await within(budgets).findByRole("rowheader", { name: new RegExp(`^${name}`) });
  const found = header.closest("tr");
  if (found === null) throw new Error(`no row for ${name}`);
  return within(found);
}

describe("Budget", () => {
  it("shows a viewer each budget with what it spent today and what picks it", async () => {
    renderAt(BUDGET, sampleDataAs("viewer"));

    const standard = await row("standard");

    expect(standard.getAllByRole("cell").map((cell) => cell.textContent)).toEqual([
      "$10",
      "$80",
      "$12.50 of $80",
      "defaults",
    ]);
    expect(screen.queryByRole("button", { name: "New budget" })).not.toBeInTheDocument();
  });

  it("creates a budget with a day and no limit per ticket", async () => {
    const user = userEvent.setup();
    renderAt(BUDGET, sampleDataAs("admin"));
    await user.click(await screen.findByRole("button", { name: "New budget" }));
    await user.type(screen.getByLabelText("Name"), "nightly");
    await user.type(screen.getByLabelText("Per day ($)"), "5");

    await user.click(screen.getByRole("button", { name: "Create budget" }));

    const nightly = (await row("nightly")).getAllByRole("cell");
    expect(nightly[0]).toHaveTextContent("None");
    expect(nightly[1]).toHaveTextContent("$5");
  });

  it("changes the amounts of a budget", async () => {
    const user = userEvent.setup();
    renderAt(BUDGET, sampleDataAs("owner"));
    await user.click((await row("standard")).getByRole("button", { name: "Edit standard" }));
    await user.clear(screen.getByLabelText("Per ticket ($)"));

    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(async () =>
      expect((await row("standard")).getAllByRole("cell")[0]).toHaveTextContent("None"),
    );
  });

  it("names what uses a budget it cannot delete", async () => {
    const user = userEvent.setup();
    renderAt(BUDGET, sampleDataAs("owner"));
    await user.click((await row("standard")).getByRole("button", { name: "Edit standard" }));
    const form = within(screen.getByRole("region", { name: "Edit budget" }));
    await user.click(form.getByRole("button", { name: "Delete" }));

    await user.click(form.getByRole("button", { name: "Delete" }));

    expect(await form.findByRole("alert")).toHaveTextContent("In use by defaults");
  });

  it("shows what each profile spent, with or without a budget", async () => {
    renderAt(BUDGET, sampleDataAs("viewer"));

    const spent = within(await screen.findByRole("region", { name: "Spent, by profile" }));

    const names = spent.getAllByRole("rowheader").map((header) => header.textContent);
    expect(names).toEqual(["defaults", "cheap", "local"]);
    const budgets = spent.getAllByRole("row").slice(1);
    expect(budgets.map((line) => within(line).getAllByRole("cell")[0]?.textContent)).toEqual([
      "standard",
      "small",
      "Unlimited",
    ]);
  });

  it("says that a budget nothing picks limits nothing", async () => {
    const data = sampleData();
    for (const profile of data.profiles[ACME] ?? []) profile.budget = null;

    renderAt(BUDGET, data);

    const small = await row("small");
    expect(small.getByText(/Limits nothing until/)).toBeInTheDocument();
  });

  it("says that nothing limits the tickets without a budget", async () => {
    const data = sampleData();
    data.budgets = {};
    renderAt(BUDGET, data);

    expect(await screen.findByText(/Every ticket spends without a limit/)).toBeInTheDocument();
  });
});
