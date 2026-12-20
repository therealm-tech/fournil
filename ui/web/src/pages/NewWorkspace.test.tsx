import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt, renderInBrowserAt } from "../../test/render";

describe("NewWorkspace", () => {
  it("suggests a slug from the name", async () => {
    const user = userEvent.setup();
    renderAt("/workspaces/new");

    await user.type(await screen.findByLabelText("Name"), "Fournée du Matin");

    expect(screen.getByLabelText("Slug")).toHaveValue("fournee-du-matin");
  });

  it("keeps the slug the person typed", async () => {
    const user = userEvent.setup();
    renderAt("/workspaces/new");
    const slug = await screen.findByLabelText("Slug");
    await user.type(slug, "bakery");

    await user.type(screen.getByLabelText("Name"), "The bakery team");

    expect(slug).toHaveValue("bakery");
  });

  it("creates the workspace and goes on to the guide's next step in it", async () => {
    const user = userEvent.setup();
    renderInBrowserAt("/workspaces/new");
    await user.type(await screen.findByLabelText("Name"), "Bakery");

    await user.click(screen.getByRole("button", { name: "Create workspace" }));

    await waitFor(() => expect(window.location.pathname).toBe("/w/bakery/setup"));
    expect(window.location.search).toBe("?step=forge");
  });

  it("says when another workspace has the slug", async () => {
    const user = userEvent.setup();
    renderAt("/workspaces/new");
    await user.type(await screen.findByLabelText("Name"), "Acme");

    await user.click(screen.getByRole("button", { name: "Create workspace" }));

    expect(await screen.findByText("This slug is taken. Choose another.")).toBeInTheDocument();
  });
});
