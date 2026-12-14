import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt, renderInBrowserAt } from "../../test/render";
import { runId, ticketId } from "../fake/data";
import { shortId } from "../format";

const RUNNING = runId("7f3a2c");

function main() {
  return within(screen.getByRole("main"));
}

describe("BackLink", () => {
  it("goes back to the view the user came from", async () => {
    const user = userEvent.setup();
    renderInBrowserAt("/history");
    const [run] = await screen.findAllByRole("link", { name: shortId(RUNNING) });
    if (run === undefined) throw new Error("the history links no run");
    await user.click(run);

    await user.click(await main().findByRole("link", { name: "Back" }));

    expect(await screen.findByRole("heading", { name: "History", level: 1 })).toBeInTheDocument();
  });

  it("goes up to the runs from a run opened by its address", async () => {
    renderAt(`/runs/${RUNNING}`);

    const up = await main().findByRole("link", { name: "Runs" });

    await waitFor(() => expect(up).toHaveAttribute("href", "/runs?project=shop"));
  });

  it("goes up to the runs from a run that is not found", async () => {
    renderAt("/runs/unknown");

    const up = await main().findByRole("link", { name: "Runs" });

    expect(up).toHaveAttribute("href", "/runs");
  });

  it("goes up to the ticket's board from a ticket opened by its address", async () => {
    renderAt(`/tickets/${encodeURIComponent(ticketId("worker", 147))}`);

    const up = await main().findByRole("link", { name: "Board" });

    await waitFor(() => expect(up).toHaveAttribute("href", "/?project=shop&milestone=0.4.0"));
  });

  it("goes up rather than back after a filter change on a page opened by its address", async () => {
    const user = userEvent.setup();
    renderInBrowserAt("/projects/shop/milestones/0.3.1");
    await screen.findByRole("link", { name: "#132 Rate limit headers" });

    await user.click(screen.getByRole("combobox", { name: "Repositories" }));
    await user.click(screen.getByRole("checkbox", { name: "acme/api github" }));

    expect(main().getByRole("link", { name: "Board" })).toHaveAttribute("href", "/?project=shop");
  });
});
