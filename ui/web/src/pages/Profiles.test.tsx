import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import { ANTHROPIC_PROVIDER, sampleData } from "../fake/data";

const PROFILES = "/w/acme/profiles";

async function row(name: string) {
  const header = await screen.findByRole("rowheader", { name: new RegExp(`^${name}`) });
  const found = header.closest("tr");
  if (found === null) throw new Error(`no row for ${name}`);
  return within(found);
}

describe("Profiles", () => {
  it("lists each profile with its label and the roles it changes", async () => {
    renderAt(PROFILES);

    const local = await row("local");

    expect(local.getByText("fournil::profile::local")).toBeInTheDocument();
    expect(local.getAllByRole("cell")[2]).toHaveTextContent("Default");
  });

  it("creates a profile with the default budget filled in", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/workspaces/:slug/profiles", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json({}, { status: 500 });
      }),
    );
    const user = userEvent.setup();
    renderAt(PROFILES);
    await user.click(await screen.findByRole("button", { name: "New profile" }));
    await user.type(screen.getByLabelText("Name"), "fast");
    await user.selectOptions(
      screen.getByLabelText("Author"),
      `${ANTHROPIC_PROVIDER}/claude-haiku-5-5`,
    );

    await user.click(screen.getByRole("button", { name: "Create profile" }));

    await waitFor(() =>
      expect(sent).toEqual({
        name: "fast",
        models: { author: { providerId: ANTHROPIC_PROVIDER, model: "claude-haiku-5-5" } },
        budget: { unit: "usd", perTicket: 10, attempts: 4, perDay: 80, perMilestone: null },
      }),
    );
  });

  it("changes a profile under its own name", async () => {
    let changed: unknown;
    server.use(
      http.put("/api/v1/workspaces/:slug/profiles/:profileName", ({ params }) => {
        changed = params.profileName;
        return HttpResponse.json({}, { status: 500 });
      }),
    );
    const user = userEvent.setup();
    renderAt(PROFILES);
    await user.click((await row("local")).getByRole("button", { name: "Edit" }));

    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(changed).toBe("local"));
    expect(screen.queryByLabelText("Name")).not.toBeInTheDocument();
  });

  it("deletes a profile", async () => {
    const user = userEvent.setup();
    renderAt(PROFILES);
    const local = await row("local");
    await user.click(local.getByRole("button", { name: "Delete" }));

    await user.click(local.getByRole("button", { name: "Delete" }));

    expect(await screen.findByText(/No profiles/)).toBeInTheDocument();
  });

  it("asks for the defaults before any profile", async () => {
    const data = sampleData();
    data.defaults = {};
    renderAt(PROFILES, data);

    expect(await screen.findByRole("link", { name: "set them first" })).toHaveAttribute(
      "href",
      "/w/acme/budget",
    );
  });
});
