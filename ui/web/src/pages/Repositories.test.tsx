import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import { repositoryId } from "../fake/data";
import { problem } from "../fake/handlers";

const REPOSITORIES = "/w/acme/repositories";

async function row(path: string) {
  const header = await screen.findByRole("rowheader", { name: new RegExp(`^${path} `) });
  const found = header.closest("tr");
  if (found === null) throw new Error(`no row for ${path}`);
  return within(found);
}

describe("Repositories", () => {
  it("attaches a repository no workspace holds", async () => {
    let attached: unknown;
    server.use(
      http.put("/api/v1/workspaces/:slug/repositories/:repositoryId", ({ params }) => {
        attached = params.repositoryId;
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = userEvent.setup();
    renderAt(REPOSITORIES);
    const infra = await row("acme/infra");

    await user.click(infra.getByRole("button", { name: "Attach" }));

    await waitFor(() => expect(attached).toBe(repositoryId("infra")));
  });

  it("shows the state the repository is in once attached", async () => {
    const user = userEvent.setup();
    renderAt(REPOSITORIES);
    const infra = await row("acme/infra");

    await user.click(infra.getByRole("button", { name: "Attach" }));

    expect(await infra.findByRole("cell", { name: "Attached" })).toBeInTheDocument();
  });

  it("detaches a repository once confirmed", async () => {
    let detached: unknown;
    server.use(
      http.delete("/api/v1/workspaces/:slug/repositories/:repositoryId", ({ params }) => {
        detached = params.repositoryId;
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = userEvent.setup();
    renderAt(REPOSITORIES);
    const api = await row("acme/api");
    await user.click(api.getByRole("button", { name: "Detach" }));

    await user.click(
      within(api.getByRole("group", { name: "Detach acme/api?" })).getByRole("button", {
        name: "Detach",
      }),
    );

    await waitFor(() => expect(detached).toBe(repositoryId("api")));
  });

  it("keeps a repository another workspace holds from being attached, without naming it", async () => {
    renderAt(REPOSITORIES);

    const billing = await row("acme/billing");

    expect(billing.getByRole("button", { name: "Attach" })).toBeDisabled();
    expect(billing.getByRole("cell", { name: "In another workspace" })).toBeInTheDocument();
  });

  it("says when another workspace took the repository first", async () => {
    server.use(
      http.put("/api/v1/workspaces/:slug/repositories/:repositoryId", () =>
        problem(409, "held-elsewhere"),
      ),
    );
    const user = userEvent.setup();
    renderAt(REPOSITORIES);
    const infra = await row("acme/infra");

    await user.click(infra.getByRole("button", { name: "Attach" }));

    expect(await infra.findByRole("alert")).toHaveTextContent(
      "Another workspace holds this repository now.",
    );
  });
});
