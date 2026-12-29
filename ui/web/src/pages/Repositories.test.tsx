import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { ACME, repositoryId, sampleData } from "../fake/data";

const REPOSITORIES = "/w/acme/repositories";

async function row(path: string) {
  const header = await screen.findByRole("rowheader", { name: new RegExp(`^${path} `) });
  const found = header.closest("tr");
  if (found === null) throw new Error(`no row for ${path}`);
  return within(found);
}

/** The attach form, open on what the GitHub connection reaches. */
async function attachForm(data = sampleData()) {
  const user = userEvent.setup();
  renderAt(REPOSITORIES, data);
  await user.click(await screen.findByRole("button", { name: "Attach repositories" }));
  await screen.findByRole("checkbox", { name: /acme\/infra/ });
  return user;
}

describe("Repositories", () => {
  it("says a repository's connection no longer serves", async () => {
    const data = sampleData();
    for (const connection of Object.values(data.forgeConnections).flat()) {
      connection.unusableReason = "GitHub refused this token";
    }
    renderAt(REPOSITORIES, data);

    const api = await row("acme/api");

    expect(await api.findByRole("cell", { name: "github Unusable" })).toBeInTheDocument();
  });

  it("lists the attached repositories with their settings", async () => {
    renderAt(REPOSITORIES);

    const api = await row("acme/api");

    await api.findByRole("cell", { name: "github" });
    expect(api.getAllByRole("cell").map((cell) => cell.textContent)).toEqual([
      "Managed",
      "github",
      "3",
      "On",
      "EditDetach",
    ]);
  });

  it("attaches several repositories at once", async () => {
    const data = sampleData();
    delete data.holders[repositoryId("billing")];
    const user = await attachForm(data);
    await user.click(screen.getByRole("checkbox", { name: "acme/infra" }));
    await user.click(screen.getByRole("checkbox", { name: "acme/billing" }));

    await user.click(screen.getByRole("button", { name: /^Attach 2\srepositories$/ }));

    expect(await row("acme/infra")).toBeDefined();
    expect(data.holders[repositoryId("infra")]).toBe(ACME);
    expect(data.holders[repositoryId("billing")]).toBe(ACME);
  });

  it("greys out a repository another workspace manages, without naming it", async () => {
    await attachForm();

    const billing = screen.getByRole("checkbox", { name: /acme\/billing/ });

    expect(billing).toBeDisabled();
    expect(billing.closest("label")).toHaveTextContent(
      /^acme\/billingManaged by another workspace$/,
    );
  });

  it("refuses to manage a repository the connection's account does not administer", async () => {
    await attachForm();

    const handbook = screen.getByRole("checkbox", { name: /acme\/handbook/ });

    expect(handbook).toBeDisabled();
  });

  it("attaches as context what it may not manage", async () => {
    const data = sampleData();
    const user = await attachForm(data);
    await user.click(screen.getByRole("radio", { name: /^Context/ }));
    await user.click(await screen.findByRole("checkbox", { name: "acme/billing" }));

    await user.click(screen.getByRole("button", { name: /^Attach 1\srepository$/ }));

    const billing = await row("acme/billing");
    expect(billing.getByRole("cell", { name: "Context" })).toBeInTheDocument();
    expect(billing.queryByRole("button", { name: /^Edit/ })).not.toBeInTheDocument();
  });

  it("finds a repository by part of its path", async () => {
    const user = await attachForm();

    await user.type(screen.getByRole("searchbox", { name: "Search" }), "infra");

    await waitFor(() =>
      expect(screen.queryByRole("checkbox", { name: /handbook/ })).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("checkbox", { name: "acme/infra" })).toBeInTheDocument();
  });

  it("says the repositories are being listed while a new connection has no list", async () => {
    const data = sampleData();
    for (const connection of data.forgeConnections[ACME] ?? []) connection.listedAt = null;
    const user = userEvent.setup();
    renderAt(REPOSITORIES, data);

    await user.click(await screen.findByRole("button", { name: "Attach repositories" }));

    expect(await screen.findByText("Listing what github reaches…")).toBeInTheDocument();
  });

  it("sends to Forge connections a workspace with none", async () => {
    const data = sampleData();
    data.forgeConnections[ACME] = [];
    const user = userEvent.setup();
    renderAt(REPOSITORIES, data);

    await user.click(await screen.findByRole("button", { name: "Attach repositories" }));

    expect(
      await screen.findByRole("link", { name: "Add one in Forge connections" }),
    ).toHaveAttribute("href", "/w/acme/connections");
  });

  it("saves a repository's settings", async () => {
    const data = sampleData();
    const user = userEvent.setup();
    renderAt(REPOSITORIES, data);
    const web = await row("acme/web");
    await user.click(web.getByRole("button", { name: "Edit acme/web" }));
    const runs = screen.getByRole("spinbutton", { name: "Runs at once" });
    await user.clear(runs);
    await user.type(runs, "5");
    await user.click(screen.getByRole("checkbox", { name: /^Merge pull requests/ }));
    await user.type(screen.getByRole("textbox", { name: "Sensitive paths" }), "deploy/**\nkeys/**");
    await user.type(screen.getByRole("textbox", { name: "Allowed paths" }), "docs/**");
    await user.type(screen.getByRole("textbox", { name: "Only issues opened by" }), "ada, lin");
    await user.type(screen.getByRole("textbox", { name: "Priority labels" }), "priority: high\nP1");

    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Edit repository" })).not.toBeInTheDocument(),
    );
    expect(data.repositories.find((r) => r.path === "acme/web")?.settings).toEqual({
      concurrency: 5,
      autoMerge: false,
      allowedAuthors: ["ada", "lin"],
      sensitivePaths: ["deploy/**", "keys/**"],
      priorityLabels: ["priority: high", "P1"],
      allowedPaths: ["docs/**"],
      tooling: { kind: "default" },
    });
  });

  it("runs the commands of a repository in an image of its own", async () => {
    const data = sampleData();
    const user = userEvent.setup();
    renderAt(REPOSITORIES, data);
    const web = await row("acme/web");
    await user.click(web.getByRole("button", { name: "Edit acme/web" }));
    const image = `ghcr.io/acme/tools@sha256:${"0a".repeat(32)}`;
    await user.selectOptions(screen.getByRole("combobox", { name: "Tools" }), "Own image");
    await user.type(screen.getByRole("textbox", { name: "Tools image" }), image);

    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(data.repositories.find((r) => r.path === "acme/web")?.settings?.tooling).toEqual({
        kind: "image",
        image,
      }),
    );
  });

  it("says how many runs detaching a repository cancels", async () => {
    const user = userEvent.setup();
    renderAt(REPOSITORIES);
    const api = await row("acme/api");

    await user.click(api.getByRole("button", { name: "Detach" }));

    expect(api.getByRole("group", { name: "Detach acme/api?" })).toHaveTextContent(
      /Cancels 1\srun in progress/,
    );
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
});
