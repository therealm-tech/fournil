import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt, renderInBrowserAt } from "../../test/render";
import { PROJECT, runId, ticketId } from "../fake/data";
import { shortId } from "../format";

const RUNNING = runId("7f3a2c");

function main() {
  return within(screen.getByRole("main"));
}

/** The page's main region, once the workspace around it has loaded. */
async function page() {
  await screen.findByRole("navigation", { name: "Main" });
  return main();
}

describe("BackLink", () => {
  it("goes back to the view the user came from", async () => {
    const user = userEvent.setup();
    renderInBrowserAt("/w/acme/history");
    const [run] = await screen.findAllByRole("link", { name: shortId(RUNNING) });
    if (run === undefined) throw new Error("the history links no run");
    await user.click(run);

    await user.click(await main().findByRole("link", { name: "Back" }));

    expect(await screen.findByRole("heading", { name: "History", level: 1 })).toBeInTheDocument();
  });

  it("goes up to the runs from a run opened by its address", async () => {
    renderAt(`/w/acme/runs/${RUNNING}`);

    const up = await (await page()).findByRole("link", { name: "Runs" });

    await waitFor(() => expect(up).toHaveAttribute("href", `/w/acme/runs?project=${PROJECT}`));
  });

  it("goes up to the runs from a run that is not found", async () => {
    renderAt("/w/acme/runs/unknown");

    const up = await (await page()).findByRole("link", { name: "Runs" });

    expect(up).toHaveAttribute("href", "/w/acme/runs");
  });

  it("goes up to the ticket's board from a ticket opened by its address", async () => {
    renderAt(`/w/acme/tickets/${encodeURIComponent(ticketId("worker", 147))}`);

    const up = await (await page()).findByRole("link", { name: "Board" });

    await waitFor(() => expect(up).toHaveAttribute("href", `/w/acme?project=${PROJECT}`));
  });

  it("goes up rather than back from a page opened by an earlier slug", async () => {
    renderInBrowserAt(`/w/acme-old/runs/${RUNNING}`);

    await waitFor(() => expect(window.location.pathname).toBe(`/w/acme/runs/${RUNNING}`));

    expect(await (await page()).findByRole("link", { name: "Runs" })).toBeInTheDocument();
  });
});
