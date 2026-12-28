import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import { ANTHROPIC_PROVIDER, LOCAL_PROVIDER, STANDARD_BUDGET, sampleData } from "../fake/data";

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
    expect(local.getAllByRole("cell")[2]).toHaveTextContent("claude-opus-5-5default");
  });

  it("creates a profile with four attempts and the budget it picks", async () => {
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
    const form = within(screen.getByRole("region", { name: "New profile" }));
    await user.type(form.getByLabelText("Name"), "fast");
    await user.selectOptions(
      form.getByLabelText("Author"),
      `${ANTHROPIC_PROVIDER}/claude-haiku-5-5`,
    );
    await user.selectOptions(
      await form.findByLabelText("Budget"),
      await form.findByRole("option", { name: "standard · $10 per ticket, $80 per day" }),
    );

    await user.click(form.getByRole("button", { name: "Create profile" }));

    await waitFor(() =>
      expect(sent).toEqual({
        name: "fast",
        models: { author: { providerId: ANTHROPIC_PROVIDER, model: "claude-haiku-5-5" } },
        attempts: 4,
        budgetId: STANDARD_BUDGET,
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
    await user.click((await row("local")).getByRole("button", { name: "Edit local" }));
    const form = within(screen.getByRole("region", { name: "Edit profile" }));

    await user.click(form.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(changed).toBe("local"));
    expect(form.queryByLabelText("Name")).not.toBeInTheDocument();
  });

  it("deletes a profile", async () => {
    const user = userEvent.setup();
    renderAt(PROFILES);
    await user.click((await row("local")).getByRole("button", { name: "Edit local" }));
    const form = within(screen.getByRole("region", { name: "Edit profile" }));
    await user.click(form.getByRole("button", { name: "Delete" }));

    await user.click(form.getByRole("button", { name: "Delete" }));

    await waitFor(() =>
      expect(screen.queryByRole("rowheader", { name: /^local/ })).not.toBeInTheDocument(),
    );
    expect(screen.queryByRole("region", { name: "Edit profile" })).not.toBeInTheDocument();
  });

  it("links a profile to its budget and calls one without a budget unlimited", async () => {
    renderAt(PROFILES);

    const cheap = await row("cheap");

    expect(cheap.getByRole("link", { name: "small" })).toHaveAttribute("href", "/w/acme/budget");
    expect((await row("local")).getAllByRole("cell")[3]).toHaveTextContent("Unlimited");
  });

  it("refuses a budget for a profile whose model has no price", async () => {
    const user = userEvent.setup();
    renderAt(PROFILES);
    await user.click((await row("local")).getByRole("button", { name: "Edit local" }));
    const form = within(screen.getByRole("region", { name: "Edit profile" }));
    await form.findByRole("option", { name: /^small/ });

    await user.selectOptions(form.getByLabelText("Budget"), "small · $3 per ticket");

    expect(form.getByRole("alert")).toHaveTextContent("qwen3-coder-30b has no price.");
    expect(form.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("asks for the defaults before any profile", async () => {
    const data = sampleData();
    data.defaults = {};
    renderAt(PROFILES, data);

    expect(
      await screen.findByText("A profile changes the workspace defaults: save them first."),
    ).toBeInTheDocument();
  });
});

function capturePut(): { sent: unknown } {
  const captured: { sent: unknown } = { sent: undefined };
  server.use(
    http.put("/api/v1/workspaces/:slug/defaults", async ({ request }) => {
      captured.sent = await request.json();
      return HttpResponse.json({}, { status: 500 });
    }),
  );
  return captured;
}

function defaults() {
  return within(screen.getByRole("region", { name: "Workspace defaults" }));
}

describe("Workspace defaults", () => {
  it("saves the model of each role, the attempts and no budget", async () => {
    const captured = capturePut();
    const user = userEvent.setup();
    renderAt(PROFILES);
    await screen.findByRole("region", { name: "Workspace defaults" });
    await user.selectOptions(
      defaults().getByLabelText("Author"),
      `${LOCAL_PROVIDER}/qwen3-coder-30b`,
    );
    await user.clear(defaults().getByLabelText("Attempts"));
    await user.type(defaults().getByLabelText("Attempts"), "2");
    await user.selectOptions(defaults().getByLabelText("Budget"), "Unlimited");

    await user.click(defaults().getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(captured.sent).toMatchObject({
        models: { author: { providerId: LOCAL_PROVIDER, model: "qwen3-coder-30b" } },
        attempts: 2,
        budgetId: null,
      }),
    );
  });

  it("suggests haiku, opus and four attempts for defaults never set", async () => {
    const data = sampleData();
    data.defaults = {};
    const user = userEvent.setup();
    renderAt(PROFILES, data);
    const captured = capturePut();
    await screen.findByLabelText("Reviewer");

    await user.click(defaults().getByRole("button", { name: "Save" }));

    const anthropic = (model: string) => ({ providerId: ANTHROPIC_PROVIDER, model });
    await waitFor(() =>
      expect(captured.sent).toEqual({
        models: {
          specCheck: anthropic("claude-haiku-5-5"),
          author: anthropic("claude-opus-5-5"),
          reviewer: anthropic("claude-opus-5-5"),
        },
        attempts: 4,
        budgetId: null,
      }),
    );
  });

  it("sends an owner with no provider to add one", async () => {
    const data = sampleData();
    data.defaults = {};
    data.profiles = {};
    data.modelProviders = {};
    renderAt(PROFILES, data);

    expect(await screen.findByRole("link", { name: "Add a model provider" })).toHaveAttribute(
      "href",
      "/w/acme/providers",
    );
  });

  it("names the profiles with a budget a model with no price would break", async () => {
    server.use(
      http.put("/api/v1/workspaces/:slug/defaults", () =>
        HttpResponse.json(
          { type: "unpriced-profiles", title: "", status: 409, detail: "cheap" },
          { status: 409 },
        ),
      ),
    );
    const user = userEvent.setup();
    renderAt(PROFILES);
    await screen.findByRole("region", { name: "Workspace defaults" });

    await user.click(defaults().getByRole("button", { name: "Save" }));

    expect(await defaults().findByRole("alert")).toHaveTextContent("with no price: cheap");
  });
});
