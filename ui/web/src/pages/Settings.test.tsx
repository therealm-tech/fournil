import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt, renderInBrowserAt } from "../../test/render";
import { server } from "../../test/setup";
import { sampleDataAs } from "../fake/data";

const SETTINGS = "/w/acme/settings";

const sensitivePaths = async () =>
  within(await screen.findByRole("region", { name: "Sensitive paths" }));

const webhooks = async () => within(await screen.findByRole("region", { name: "Webhooks" }));

describe("Settings", () => {
  it("says why a webhook's last message failed", async () => {
    renderAt(SETTINGS);

    const section = await webhooks();

    const failing = await section.findByRole("rowheader", { name: /^on call/ });
    expect(failing).toHaveTextContent("Last message failed: the chat no longer knows");
  });

  it("adds a webhook, its URL typed in a password field", async () => {
    const user = userEvent.setup();
    renderAt(SETTINGS, sampleDataAs("admin"));
    const section = await webhooks();
    await user.click(await section.findByRole("button", { name: "Add a webhook" }));
    await user.click(section.getByRole("radio", { name: "Discord" }));
    await user.type(section.getByLabelText("Name"), "ops");
    const url = section.getByLabelText("URL");
    await user.type(url, "https://discord.com/api/webhooks/1/x");

    await user.click(section.getByRole("button", { name: "Add webhook" }));

    expect(url).toHaveAttribute("type", "password");
    expect(await section.findByRole("rowheader", { name: /^ops/ })).toHaveTextContent("Discord");
  });

  it("points at the URL the chat refused", async () => {
    const user = userEvent.setup();
    renderAt(SETTINGS);
    const section = await webhooks();
    await user.click(await section.findByRole("button", { name: "Add a webhook" }));
    await user.type(section.getByLabelText("Name"), "ops");
    await user.type(section.getByLabelText("URL"), "nowhere");

    await user.click(section.getByRole("button", { name: "Add webhook" }));

    expect(await section.findByRole("alert")).toHaveTextContent("URL: not a URL");
  });

  it("renames a webhook and keeps its URL", async () => {
    let sent: unknown;
    server.use(
      http.patch("/api/v1/workspaces/:slug/webhooks/:id", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json({}, { status: 500 });
      }),
    );
    const user = userEvent.setup();
    renderAt(SETTINGS);
    const section = await webhooks();
    await user.click((await section.findAllByRole("button", { name: "Edit" }))[0] as HTMLElement);
    const name = section.getByLabelText("Name");
    await user.clear(name);
    await user.type(name, "ops");

    await user.click(section.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(sent).toEqual({ name: "ops" }));
  });

  it("deletes a webhook once confirmed", async () => {
    const data = sampleDataAs("admin");
    const user = userEvent.setup();
    renderAt(SETTINGS, data);
    const section = await webhooks();
    await user.click((await section.findAllByRole("button", { name: "Delete" }))[0] as HTMLElement);

    await user.click(section.getAllByRole("button", { name: "Delete" })[0] as HTMLElement);

    await waitFor(() => expect(data.webhooks).toHaveLength(1));
  });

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
