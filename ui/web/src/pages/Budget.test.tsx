import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import { ANTHROPIC_PROVIDER, LOCAL_PROVIDER, sampleData, sampleDataAs } from "../fake/data";

const BUDGET = "/w/acme/budget";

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

describe("Budget", () => {
  it("shows a viewer the default models and budget, read-only", async () => {
    renderAt(BUDGET, sampleDataAs("viewer"));

    expect(
      await screen.findByRole("row", { name: "Author anthropic · claude-opus-5-5" }),
    ).toBeVisible();
    expect(screen.getByRole("row", { name: "Per day $80" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Save" })).not.toBeInTheDocument();
  });

  it("saves the default models and budget", async () => {
    const captured = capturePut();
    const user = userEvent.setup();
    renderAt(BUDGET);
    const author = await screen.findByLabelText("Author");
    await user.selectOptions(author, `${LOCAL_PROVIDER}/qwen3-coder-30b`);
    await user.click(screen.getByRole("radio", { name: "Tokens" }));
    await user.clear(screen.getByLabelText("Per ticket"));
    await user.type(screen.getByLabelText("Per ticket"), "2000000");

    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(captured.sent).toMatchObject({
        models: { author: { providerId: LOCAL_PROVIDER, model: "qwen3-coder-30b" } },
        budget: { unit: "tokens", perTicket: 2_000_000, attempts: 4, perDay: 80, perRelease: 5 },
      }),
    );
  });

  it("suggests haiku, opus and sonnet, and $10 a ticket, for defaults never set", async () => {
    const data = sampleData();
    data.defaults = {};
    const user = userEvent.setup();
    renderAt(BUDGET, data);
    const captured = capturePut();
    await screen.findByLabelText("Releaser");

    await user.click(screen.getByRole("button", { name: "Save" }));

    const anthropic = (model: string) => ({ providerId: ANTHROPIC_PROVIDER, model });
    await waitFor(() =>
      expect(captured.sent).toEqual({
        models: {
          specCheck: anthropic("claude-haiku-5-5"),
          author: anthropic("claude-opus-5-5"),
          reviewer: anthropic("claude-opus-5-5"),
          releaser: anthropic("claude-sonnet-5-5"),
        },
        budget: {
          unit: "usd",
          perTicket: 10,
          attempts: 4,
          perDay: 80,
          perMilestone: null,
          perRelease: 5,
        },
      }),
    );
  });

  it("sends an owner with no provider to add one", async () => {
    const data = sampleData();
    data.defaults = {};
    data.profiles = {};
    data.modelProviders = {};
    renderAt(BUDGET, data);

    expect(await screen.findByRole("link", { name: "Add a model provider" })).toHaveAttribute(
      "href",
      "/w/acme/providers",
    );
  });

  it("names the dollar profiles a model with no price would break", async () => {
    server.use(
      http.put("/api/v1/workspaces/:slug/defaults", () =>
        HttpResponse.json(
          { type: "unpriced-profiles", title: "", status: 409, detail: "cheap" },
          { status: 409 },
        ),
      ),
    );
    const user = userEvent.setup();
    renderAt(BUDGET);
    await screen.findByLabelText("Author");

    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("with no price: cheap");
  });
});
