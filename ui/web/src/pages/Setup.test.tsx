import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt, renderInBrowserAt } from "../../test/render";
import { ACME, type FakeData, GITHUB_CONNECTION, repositoryId, sampleData } from "../fake/data";

const FRESH = "0193c4e2-0000-7000-8000-0000000000f9";

/** The sample data, with `mara`: a workspace of its owner's that holds nothing yet. */
function withFreshWorkspace(): FakeData {
  const data = sampleData();
  data.workspaces.push({
    id: FRESH,
    slug: "mara",
    name: "Mara",
    role: "owner",
    createdAt: new Date().toISOString(),
  });
  return data;
}

/** The fresh workspace, connected to GitHub as ACME is. */
function withConnection(): FakeData {
  const data = withFreshWorkspace();
  data.forgeConnections[FRESH] = (data.forgeConnections[ACME] ?? []).filter(
    (connection) => connection.id === GITHUB_CONNECTION,
  );
  return data;
}

/** The fresh workspace, connected, with a repository of its own. */
function withRepository(): FakeData {
  const data = withConnection();
  data.holders[repositoryId("api")] = FRESH;
  return data;
}

/** The fresh workspace with ACME's providers of `kind`. */
function withProvider(kind: "anthropicApiKey" | "openaiCompatible"): FakeData {
  const data = withFreshWorkspace();
  data.modelProviders[FRESH] = (data.modelProviders[ACME] ?? []).filter(
    (provider) => provider.kind === kind,
  );
  return data;
}

function selected(label: string): string | undefined {
  const select = screen.getByRole("combobox", { name: label });
  return (
    within(select).getByRole<HTMLOptionElement>("option", { selected: true }).textContent ??
    undefined
  );
}

describe("First sign-in guide", () => {
  it("opens for someone signed in who belongs to no workspace", async () => {
    const data = sampleData();
    data.workspaces = [];

    renderAt("/", data);

    const steps = await screen.findByRole("list", { name: "Setup steps" });
    expect(within(steps).getByText("Your workspace").closest("li")).toHaveAttribute(
      "aria-current",
      "step",
    );
  });

  it("starts from the switcher's Create a workspace", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme/history");
    await screen.findByRole("navigation", { name: "Main" });

    await user.click(screen.getByText("Switch workspace"));
    await user.click(screen.getByRole("link", { name: "Create a workspace" }));

    expect(await screen.findByRole("list", { name: "Setup steps" })).toBeInTheDocument();
  });

  it("is not shown to someone who joins through a member invitation", async () => {
    const user = userEvent.setup();
    const data = sampleData();
    data.workspaces = [];
    renderInBrowserAt("/join#the-secret", data);

    await user.click(await screen.findByRole("button", { name: "Join" }));

    await waitFor(() => expect(window.location.pathname).toBe("/w/partners"));
    expect(screen.queryByRole("list", { name: "Setup steps" })).not.toBeInTheDocument();
  });

  it("moves on from the new workspace to a forge connection", async () => {
    const user = userEvent.setup();
    const data = sampleData();
    data.workspaces = [];
    renderAt("/", data);
    await user.type(await screen.findByLabelText("Name"), "Mara");

    await user.click(screen.getByRole("button", { name: "Create workspace" }));

    expect(await screen.findByRole("button", { name: "Add a connection" })).toBeInTheDocument();
  });

  it("connects a forge without leaving the guide", async () => {
    const user = userEvent.setup();
    renderAt("/w/mara/setup?step=forge", withFreshWorkspace());
    await user.click(await screen.findByRole("button", { name: "Add a connection" }));
    await user.click(screen.getByRole("radio", { name: "GitHub fine-grained token" }));
    await user.type(screen.getByLabelText("Name"), "github");
    await user.type(screen.getByLabelText("Token"), "a-test-token");

    await user.click(screen.getByRole("button", { name: "Add connection" }));

    const connections = await screen.findByRole("list", { name: "Forge connections" });
    expect(connections).toHaveTextContent("github");
    expect(screen.getByRole("button", { name: "Next" })).toBeInTheDocument();
  });

  it("attaches the first repository, then moves on to the models", async () => {
    const user = userEvent.setup();
    const data = withConnection();
    renderAt("/w/mara/setup?step=repository", data);
    await user.click(await screen.findByRole("checkbox", { name: "acme/infra" }));

    await user.click(screen.getByRole("button", { name: /^Attach 1\srepository$/ }));

    expect(await screen.findByRole("heading", { name: "Models" })).toBeInTheDocument();
    expect(data.holders[repositoryId("infra")]).toBe(FRESH);
  });

  it("skips the repository to the models", async () => {
    const user = userEvent.setup();
    renderAt("/w/mara/setup?step=repository", withFreshWorkspace());

    await user.click(await screen.findByRole("button", { name: "Skip for now" }));

    expect(await screen.findByRole("heading", { name: "Models" })).toBeInTheDocument();
  });

  it("ends on the Board when the models are skipped", async () => {
    const user = userEvent.setup();
    renderAt("/w/mara/setup?step=models", withFreshWorkspace());

    await user.click(await screen.findByRole("button", { name: "Skip for now" }));

    expect(await screen.findByRole("heading", { name: "Board" })).toBeInTheDocument();
  });

  it("takes a model provider, then offers its models", async () => {
    const user = userEvent.setup();
    renderAt("/w/mara/setup?step=models", withFreshWorkspace());
    await user.type(await screen.findByLabelText("Name"), "anthropic");
    await user.type(screen.getByLabelText("API key"), "a-test-key");

    await user.click(screen.getByRole("button", { name: "Add provider" }));

    expect(await screen.findByRole("combobox", { name: "Reviewer" })).toBeInTheDocument();
  });

  it("does not ask for a provider again when the saved one offers no model", async () => {
    const data = withProvider("openaiCompatible");
    for (const provider of data.modelProviders[FRESH] ?? []) provider.models = [];

    renderAt("/w/mara/setup?step=models", data);

    expect(await screen.findByText(/No provider offers a model/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add provider" })).not.toBeInTheDocument();
  });

  it("proposes haiku, opus and opus for an Anthropic provider", async () => {
    renderAt("/w/mara/setup?step=models", withProvider("anthropicApiKey"));

    await screen.findByRole("combobox", { name: "Reviewer" });

    expect(["Spec check", "Author", "Reviewer"].map((role) => selected(role))).toEqual([
      "anthropic · claude-haiku-5-5",
      "anthropic · claude-opus-5-5",
      "anthropic · claude-opus-5-5",
    ]);
  });

  it("proposes an OpenAI-compatible endpoint's model for every role", async () => {
    renderAt("/w/mara/setup?step=models", withProvider("openaiCompatible"));

    await screen.findByRole("combobox", { name: "Reviewer" });

    expect(["Spec check", "Author", "Reviewer"].map((role) => selected(role))).toEqual(
      Array(3).fill("acme-llm · qwen3-coder-30b (no price)"),
    );
  });

  it("sets the defaults with neither budget nor profile", async () => {
    const user = userEvent.setup();
    const data = withProvider("anthropicApiKey");
    renderAt("/w/mara/setup?step=models", data);

    await user.click(await screen.findByRole("button", { name: "Save and finish" }));

    expect(await screen.findByRole("heading", { name: "Board" })).toBeInTheDocument();
    expect(data.defaults[FRESH]?.attempts).toBe(4);
    expect(data.defaults[FRESH]?.budget ?? null).toBeNull();
    expect(data.budgets[FRESH] ?? []).toEqual([]);
    expect(data.profiles[FRESH] ?? []).toEqual([]);
  });

  it("says where to put the first label", async () => {
    renderAt("/w/mara/setup?step=models", withRepository());

    expect(await screen.findByText(/on an issue of/)).toHaveTextContent("fournil::ready");
  });

  it("resumes at the first step whose thing the workspace lacks", async () => {
    renderAt("/w/mara/setup", withRepository());

    expect(await screen.findByRole("heading", { name: "Models" })).toBeInTheDocument();
  });
});
