import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt, renderInBrowserAt } from "../../test/render";
import { sampleDataAs } from "../fake/data";

const SETTINGS = "/w/acme/settings";

const sensitivePaths = async () =>
  within(await screen.findByRole("region", { name: "Sensitive paths" }));

describe("Settings", () => {
  it("says how the sensitive paths differ from the instance's", async () => {
    renderAt(SETTINGS);

    const section = await sensitivePaths();

    expect(await section.findByText(/^In the instance/)).toHaveTextContent("mise.lock");
    expect(section.getByText(/^In this workspace/)).toHaveTextContent("infra/**");
  });

  it("takes the instance's sensitive paths again", async () => {
    const data = sampleDataAs("admin");
    const user = userEvent.setup();
    renderAt(SETTINGS, data);
    const section = await sensitivePaths();
    await user.click(await section.findByRole("button", { name: "Use the instance's list" }));

    await user.click(section.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(data.sensitivePaths.paths).toEqual(data.sensitivePaths.instancePaths),
    );
  });

  it("removes every sensitive path", async () => {
    const data = sampleDataAs("admin");
    const user = userEvent.setup();
    renderAt(SETTINGS, data);
    const section = await sensitivePaths();
    await user.clear(await section.findByRole("textbox"));

    await user.click(section.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(data.sensitivePaths.paths).toEqual([]));
  });

  it("renames the workspace and moves to its new address", async () => {
    const user = userEvent.setup();
    renderInBrowserAt(SETTINGS);
    const slug = await screen.findByLabelText("Slug");
    await user.clear(slug);
    await user.type(slug, "acme-corp");

    await user.click(
      within(slug.closest("form") as HTMLElement).getByRole("button", { name: "Save" }),
    );

    await waitFor(() => expect(window.location.pathname).toBe("/w/acme-corp/settings"));
  });

  it("says when another workspace has the slug", async () => {
    const user = userEvent.setup();
    renderAt(SETTINGS);
    const slug = await screen.findByLabelText("Slug");
    await user.clear(slug);
    await user.type(slug, "labs");

    await user.click(
      within(slug.closest("form") as HTMLElement).getByRole("button", { name: "Save" }),
    );

    expect(await screen.findByText("This slug is taken. Choose another.")).toBeInTheDocument();
  });

  it("says what deleting the workspace erases", async () => {
    renderAt(SETTINGS);

    const zone = await screen.findByRole("region", { name: "Delete workspace" });

    expect(zone).toHaveTextContent("mirrors, clones, artifacts and transcripts");
  });

  it("deletes the workspace only once its slug is typed", async () => {
    const user = userEvent.setup();
    renderAt(SETTINGS);

    await user.type(await screen.findByLabelText("Type acme to confirm"), "acm");

    expect(screen.getByRole("button", { name: "Delete workspace" })).toBeDisabled();
  });

  it("deletes the workspace and goes to another one", async () => {
    const user = userEvent.setup();
    renderInBrowserAt(SETTINGS);
    await user.type(await screen.findByLabelText("Type acme to confirm"), "acme");

    await user.click(screen.getByRole("button", { name: "Delete workspace" }));

    await waitFor(() => expect(window.location.pathname).toBe("/w/labs"));
  });

  it("keeps the deletion from an admin", async () => {
    renderAt(SETTINGS, sampleDataAs("admin"));

    await screen.findByLabelText("Slug");

    expect(screen.queryByRole("region", { name: "Delete workspace" })).not.toBeInTheDocument();
  });
});
