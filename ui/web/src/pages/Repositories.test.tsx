import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import { repositoryId, sampleData } from "../fake/data";

const REPOSITORIES = "/w/acme/repositories";

async function row(path: string) {
  const header = await screen.findByRole("rowheader", { name: new RegExp(`^${path} `) });
  const found = header.closest("tr");
  if (found === null) throw new Error(`no row for ${path}`);
  return within(found);
}

function plainAccount() {
  const data = sampleData();
  const user = data.session.user;
  if (!user) throw new Error("the sample data has a session");
  data.session = { ...data.session, user: { ...user, instanceRole: null } };
  return data;
}

describe("Repositories", () => {
  it("lists the repositories the workspace holds", async () => {
    renderAt(REPOSITORIES);

    expect(await row("acme/api")).toBeDefined();
    expect(screen.queryByRole("rowheader", { name: /^acme\/infra / })).not.toBeInTheDocument();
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

  it("drops a detached repository from the list", async () => {
    const user = userEvent.setup();
    renderAt(REPOSITORIES);
    const api = await row("acme/api");
    await user.click(api.getByRole("button", { name: "Detach" }));

    await user.click(
      within(api.getByRole("group", { name: "Detach acme/api?" })).getByRole("button", {
        name: "Detach",
      }),
    );

    await waitFor(() =>
      expect(screen.queryByRole("rowheader", { name: /^acme\/api / })).not.toBeInTheDocument(),
    );
  });

  it("links an instance admin to where repositories are attached", async () => {
    renderAt(REPOSITORIES);

    expect(await screen.findByRole("link", { name: "Attach one" })).toHaveAttribute(
      "href",
      "/admin",
    );
  });

  it("says who attaches repositories, with no link for an account that is no instance admin", async () => {
    renderAt(REPOSITORIES, plainAccount());

    expect(await screen.findByText("An instance admin attaches repositories.")).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Attach one" })).not.toBeInTheDocument();
  });
});
