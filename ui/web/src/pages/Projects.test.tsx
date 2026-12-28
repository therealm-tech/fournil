import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { PAYMENTS, repositoryId, sampleData, sampleDataWithPayments } from "../fake/data";

const PROJECTS = "/w/acme/projects";

async function row(name: string) {
  const header = await screen.findByRole("rowheader", { name: new RegExp(`^${name}`) });
  const found = header.closest("tr");
  if (found === null) throw new Error(`no row for ${name}`);
  return within(found);
}

describe("Projects", () => {
  it("is reached from the settings while there is one project", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme/settings");

    await user.click(await screen.findByRole("link", { name: "Manage projects" }));

    expect(await screen.findByRole("heading", { name: "Projects", level: 1 })).toBeInTheDocument();
  });

  it("counts the repositories of each project", async () => {
    renderAt(PROJECTS, sampleDataWithPayments());

    const payments = await row("Payments");

    expect(await payments.findByRole("cell", { name: "1" })).toBeInTheDocument();
  });

  it("creates a project", async () => {
    const user = userEvent.setup();
    renderAt(PROJECTS);
    await user.click(await screen.findByRole("button", { name: "New project" }));
    await user.type(screen.getByLabelText("Name"), "Payments");

    await user.click(screen.getByRole("button", { name: "Create project" }));

    expect(await row("Payments")).toBeDefined();
  });

  it("refuses the name of another project", async () => {
    const user = userEvent.setup();
    renderAt(PROJECTS, sampleDataWithPayments());
    await user.click((await row("shop")).getByRole("button", { name: "Rename shop" }));
    const name = screen.getByLabelText("Name");
    await user.clear(name);
    await user.type(name, "payments");

    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("This name is taken");
  });

  it("offers no way to delete the default project", async () => {
    renderAt(PROJECTS, sampleDataWithPayments());

    const shop = await row("shop");

    expect(shop.queryByRole("button", { name: "Delete" })).not.toBeInTheDocument();
  });

  it("makes another project the default one", async () => {
    const user = userEvent.setup();
    renderAt(PROJECTS, sampleDataWithPayments());

    await user.click(
      (await row("Payments")).getByRole("button", { name: "Make Payments the default" }),
    );

    expect(await screen.findByRole("rowheader", { name: "Payments Default" })).toBeInTheDocument();
  });

  it("names the run that keeps a project", async () => {
    const user = userEvent.setup();
    renderAt(PROJECTS, sampleDataWithPayments());
    const payments = await row("Payments");
    await user.click(payments.getByRole("button", { name: "Delete" }));

    await user.click(payments.getByRole("button", { name: "Delete" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "A run is in progress on acme/worker",
    );
  });

  it("returns the repositories of a deleted project to the default one", async () => {
    const user = userEvent.setup();
    const data = sampleDataWithPayments();
    for (const repository of data.repositories) repository.activeRuns = 0;
    renderAt(PROJECTS, data);
    const payments = await row("Payments");
    await user.click(payments.getByRole("button", { name: "Delete" }));

    await user.click(payments.getByRole("button", { name: "Delete" }));

    await waitFor(() => expect(data.projects.map(({ id }) => id)).not.toContain(PAYMENTS));
    expect((await row("shop")).getByRole("cell", { name: "3" })).toBeInTheDocument();
  });
});

describe("Repository projects", () => {
  it("leaves projects unsaid while there is one", async () => {
    renderAt("/w/acme/repositories", sampleData());

    const api = await row("acme/api");

    expect(api.queryByRole("button", { name: /^Projects/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("columnheader", { name: "Projects" })).not.toBeInTheDocument();
  });

  it("puts a repository in a second project", async () => {
    const user = userEvent.setup();
    const data = sampleDataWithPayments();
    renderAt("/w/acme/repositories", data);
    await user.click(await screen.findByRole("button", { name: "Projects of acme/api" }));
    await user.click(screen.getByRole("checkbox", { name: "Payments" }));

    await user.click(screen.getByRole("button", { name: "Save" }));

    const api = await row("acme/api");
    expect(await api.findByRole("cell", { name: "shop, Payments" })).toBeInTheDocument();
    const stored = data.repositories.find(({ id }) => id === repositoryId("api"));
    expect(stored?.projectIds).toHaveLength(2);
  });

  it("keeps a repository in its project while a run is in progress", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme/repositories", sampleDataWithPayments());
    await user.click(await screen.findByRole("button", { name: "Projects of acme/api" }));
    await user.click(screen.getByRole("checkbox", { name: "shop" }));

    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("A run is in progress on acme/api");
  });
});
