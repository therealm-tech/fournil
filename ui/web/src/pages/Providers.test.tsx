import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import { sampleDataAs } from "../fake/data";

const PROVIDERS = "/w/acme/providers";

async function row(name: string) {
  const header = await screen.findByRole("rowheader", { name: new RegExp(`^${name}`) });
  const found = header.closest("tr");
  if (found === null) throw new Error(`no row for ${name}`);
  return within(found);
}

describe("Providers", () => {
  it("says whether each provider holds a credential", async () => {
    renderAt(PROVIDERS);

    const local = await row("acme-llm");

    expect(local.getByText("None")).toBeInTheDocument();
    expect((await row("anthropic")).getByText("Stored")).toBeInTheDocument();
  });

  it("asks for a credential in a password field, never filled in", async () => {
    const user = userEvent.setup();
    renderAt(PROVIDERS);

    await user.click(await screen.findByRole("button", { name: "Add a provider" }));

    const key = screen.getByLabelText("API key");
    expect(key).toHaveAttribute("type", "password");
    expect(key).toHaveValue("");
  });

  it("warns that the agents can read a subscription token", async () => {
    const user = userEvent.setup();
    renderAt(PROVIDERS);
    await user.click(await screen.findByRole("button", { name: "Add a provider" }));

    await user.click(screen.getByRole("radio", { name: "Claude subscription token" }));

    expect(screen.getByLabelText("Token")).toHaveAccessibleDescription(
      /agents of this workspace's runs can read this token/,
    );
  });

  it("sends an endpoint's base URL and declared models", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/workspaces/:slug/model-providers", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json({}, { status: 500 });
      }),
    );
    const user = userEvent.setup();
    renderAt(PROVIDERS);
    await user.click(await screen.findByRole("button", { name: "Add a provider" }));
    await user.click(screen.getByRole("radio", { name: "OpenAI-compatible endpoint" }));
    await user.type(screen.getByLabelText("Name"), "local");
    await user.type(screen.getByLabelText("Base URL"), "https://llm.acme.example/v1");
    await user.type(screen.getByLabelText("Model"), "qwen3-coder");
    await user.type(screen.getByLabelText("Input"), "0.5");

    await user.click(screen.getByRole("button", { name: "Add provider" }));

    await waitFor(() =>
      expect(sent).toEqual({
        name: "local",
        kind: "openaiCompatible",
        baseUrl: "https://llm.acme.example/v1",
        models: [{ id: "qwen3-coder", inputUsdPerMtok: 0.5, outputUsdPerMtok: null }],
      }),
    );
  });

  it("points at the credential the provider refused", async () => {
    const user = userEvent.setup();
    renderAt(PROVIDERS);
    await user.click(await screen.findByRole("button", { name: "Add a provider" }));
    await user.type(screen.getByLabelText("Name"), "second");
    await user.type(screen.getByLabelText("API key"), "refused");

    await user.click(screen.getByRole("button", { name: "Add provider" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Credential: the provider refused this credential",
    );
  });

  it("sends a replaced credential alone", async () => {
    let sent: unknown;
    server.use(
      http.patch("/api/v1/workspaces/:slug/model-providers/:providerId", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json({}, { status: 500 });
      }),
    );
    const user = userEvent.setup();
    renderAt(PROVIDERS);
    const anthropic = await row("anthropic");
    await user.click(anthropic.getByRole("button", { name: "Replace" }));
    await user.type(anthropic.getByLabelText("New API key"), "sk-ant-new");

    await user.click(anthropic.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(sent).toEqual({ credential: "sk-ant-new" }));
  });

  it("says how long to wait after too many checks", async () => {
    const user = userEvent.setup();
    renderAt(PROVIDERS);
    const anthropic = await row("anthropic");
    await user.click(anthropic.getByRole("button", { name: "Replace" }));
    await user.type(anthropic.getByLabelText("New API key"), "too-many");

    await user.click(anthropic.getByRole("button", { name: "Save" }));

    expect(await anthropic.findByRole("alert")).toHaveTextContent(
      "Too many checks. Try again in 9 minutes.",
    );
  });

  it("says what uses a provider it cannot delete", async () => {
    const user = userEvent.setup();
    renderAt(PROVIDERS);
    const anthropic = await row("anthropic");
    await user.click(anthropic.getByRole("button", { name: "Delete" }));

    await user.click(anthropic.getByRole("button", { name: "Delete" }));

    expect(await anthropic.findByRole("alert")).toHaveTextContent("In use by defaults");
  });

  it("deletes a provider nothing uses", async () => {
    const data = sampleDataAs("admin");
    data.profiles = {};
    renderAt(PROVIDERS, data);
    const user = userEvent.setup();
    const local = await row("acme-llm");
    await user.click(local.getByRole("button", { name: "Delete" }));

    await user.click(local.getByRole("button", { name: "Delete" }));

    await waitFor(() =>
      expect(screen.queryByRole("rowheader", { name: /^acme-llm/ })).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("rowheader", { name: /^anthropic/ })).toBeInTheDocument();
  });

  it("changes an endpoint's name, base URL and model prices", async () => {
    let sent: unknown;
    server.use(
      http.patch("/api/v1/workspaces/:slug/model-providers/:providerId", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json({}, { status: 500 });
      }),
    );
    const user = userEvent.setup();
    renderAt(PROVIDERS);
    await user.click((await row("acme-llm")).getByRole("button", { name: "Edit" }));
    const form = within(screen.getByRole("region", { name: "Edit provider" }));
    await user.clear(form.getByLabelText("Name"));
    await user.type(form.getByLabelText("Name"), "gpu");
    await user.clear(form.getByLabelText("Base URL"));
    await user.type(form.getByLabelText("Base URL"), "https://gpu.acme.example/v1");
    await user.type(form.getByLabelText("Input"), "0.2");
    await user.type(form.getByLabelText("Output"), "0.8");

    await user.click(form.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(sent).toEqual({
        name: "gpu",
        baseUrl: "https://gpu.acme.example/v1",
        models: [{ id: "qwen3-coder-30b", inputUsdPerMtok: 0.2, outputUsdPerMtok: 0.8 }],
      }),
    );
  });

  it("asks for the key again when an endpoint holding one moves", async () => {
    const data = sampleDataAs("admin");
    for (const provider of Object.values(data.modelProviders).flat()) {
      provider.credentialStored = true;
    }
    renderAt(PROVIDERS, data);
    const user = userEvent.setup();
    await user.click((await row("acme-llm")).getByRole("button", { name: "Edit" }));
    const form = within(screen.getByRole("region", { name: "Edit provider" }));
    await user.clear(form.getByLabelText("Base URL"));
    await user.type(form.getByLabelText("Base URL"), "https://gpu.acme.example/v1");
    await user.type(form.getByLabelText("API key"), "sk-gpu");

    await user.click(form.getByRole("button", { name: "Save" }));

    expect(
      await screen.findByRole("rowheader", { name: /gpu\.acme\.example/ }),
    ).toBeInTheDocument();
  });

  it("changes an Anthropic provider's name alone", async () => {
    let sent: unknown;
    server.use(
      http.patch("/api/v1/workspaces/:slug/model-providers/:providerId", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json({}, { status: 500 });
      }),
    );
    const user = userEvent.setup();
    renderAt(PROVIDERS);
    await user.click((await row("anthropic")).getByRole("button", { name: "Edit" }));
    const form = within(screen.getByRole("region", { name: "Edit provider" }));

    await user.click(form.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(sent).toEqual({ name: "anthropic" }));
    expect(form.queryByLabelText("Base URL")).not.toBeInTheDocument();
  });

  it("says what still uses a model it removes", async () => {
    const user = userEvent.setup();
    renderAt(PROVIDERS);
    await user.click((await row("acme-llm")).getByRole("button", { name: "Edit" }));
    const form = within(screen.getByRole("region", { name: "Edit provider" }));
    await user.click(form.getByRole("button", { name: "Add a model" }));
    await user.type(form.getByLabelText("Model 2"), "qwen3-32b");
    await user.click(form.getByRole("button", { name: "Remove qwen3-coder-30b" }));

    await user.click(form.getByRole("button", { name: "Save" }));

    expect(await form.findByRole("alert")).toHaveTextContent("In use by local");
  });
});
