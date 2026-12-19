import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";

function rowOf(region: string, title: string) {
  const row = within(screen.getByRole("region", { name: region }))
    .getByRole("link", { name: title })
    .closest("tr");
  if (row === null) throw new Error(`${title} is not in a row of ${region}`);
  return row;
}

function tile(label: string) {
  const term = screen.getByText(label, { selector: "dt" });
  const tile = term.closest(".tile");
  if (tile === null) throw new Error(`${label} is not a tile`);
  return tile;
}

async function renderRuns() {
  renderAt("/w/acme/runs");
  await screen.findByRole("link", { name: "Rate-limit login attempts" });
}

describe("Runs", () => {
  it("lists a live run with its ticket, its try and its resumed session", async () => {
    await renderRuns();

    const row = rowOf("Live", "Webhook delivery table");

    await waitFor(() => expect(row).toHaveTextContent("worker #147 · try 2/4 · resumed"));
    expect(row).toHaveTextContent("$2.31 · 415.8K tokenspartial");
  });

  it("gives a finished run its outcome", async () => {
    await renderRuns();

    const row = rowOf("Finished today", "Rate-limit login attempts");

    expect(row).toHaveTextContent("Changes requested");
  });

  it("counts today's runs by role", async () => {
    await renderRuns();

    const runs = tile("Runs today");

    expect(runs).toHaveTextContent("Runs today43 author · 1 reviewer");
  });

  it("shows today's cost in dollars beside tokens, against no daily cap", async () => {
    await renderRuns();

    const cost = tile("Cost today");

    expect(cost).toHaveTextContent("Cost today$6.17 · 1.1M tokenspartial");
    expect(screen.queryByText(/Daily budget/)).not.toBeInTheDocument();
  });

  it("shares today's cost out between the repositories", async () => {
    await renderRuns();

    const cost = screen.getByRole("region", { name: "Cost today by repository" });

    expect(
      within(cost)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual([
      "worker$4.87 · 876.6K\u00a0tokenspartial",
      "api$1.30 · 234K\u00a0tokenspartial",
      "web$0.00",
    ]);
  });

  it("keeps only the runs of the role picked", async () => {
    await renderRuns();
    const user = userEvent.setup();

    await user.click(screen.getByRole("button", { name: "Reviewer" }));

    expect(screen.getByRole("region", { name: "Live" })).toHaveTextContent("No run matches.");
    expect(
      within(screen.getByRole("region", { name: "Finished today" })).getAllByRole("row"),
    ).toHaveLength(2);
  });

  it("finds a run by its ticket's issue number", async () => {
    await renderRuns();
    const user = userEvent.setup();

    await user.type(screen.getByRole("searchbox", { name: "Find" }), "#144");

    expect(
      within(screen.getByRole("region", { name: "Live" }))
        .getAllByRole("link")
        .map((link) => link.textContent),
    ).toEqual(["002c9e41", "Paginate /orders"]);
    expect(screen.getByRole("region", { name: "Finished today" })).toHaveTextContent(
      "No run matches.",
    );
  });
});
