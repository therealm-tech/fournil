import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt, renderInBrowserAt } from "../../test/render";
import { ACME, type FakeData, repositoryId, sampleData } from "../fake/data";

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
    expect(within(steps).getByText("Workspace").closest("li")).toHaveAttribute(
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

  it("moves on from the new workspace to the forges the instance is connected to", async () => {
    const user = userEvent.setup();
    const data = sampleData();
    data.workspaces = [];
    renderAt("/", data);
    await user.type(await screen.findByLabelText("Name"), "Mara");

    await user.click(screen.getByRole("button", { name: "Create workspace" }));

    const forges = await screen.findByRole("list", { name: "Forges" });
    expect(forges).toHaveTextContent("GitHubhttps://github.com");
    expect(forges).toHaveTextContent("GitLabhttps://gitlab.example.com");
  });

  it("moves past the forge connection to the repository", async () => {
    const user = userEvent.setup();
    renderAt("/w/mara/setup?step=forge", withFreshWorkspace());

    await user.click(await screen.findByRole("button", { name: "Next" }));

    expect(await screen.findByRole("heading", { name: "Repository" })).toBeInTheDocument();
  });

  it("lets an instance admin attach a repository to the workspace", async () => {
    const user = userEvent.setup();
    const data = withFreshWorkspace();
    renderAt("/w/mara/setup?step=repository", data);
    await user.selectOptions(
      await screen.findByRole("combobox", { name: "Repository" }),
      "acme/infra",
    );

    await user.click(screen.getByRole("button", { name: "Attach" }));

    expect(await screen.findByRole("button", { name: "Next" })).toBeInTheDocument();
    expect(data.holders[repositoryId("infra")]).toBe(FRESH);
  });

  it("asks an instance admin for no workspace slug", async () => {
    renderAt("/w/mara/setup?step=repository", withFreshWorkspace());

    await screen.findByRole("combobox", { name: "Repository" });

    expect(screen.queryByRole("textbox", { name: "Workspace slug" })).not.toBeInTheDocument();
  });

  it("tells someone who is no instance admin who attaches the repositories", async () => {
    const data = withFreshWorkspace();
    if (data.session.user) data.session.user.instanceRole = null;

    renderAt("/w/mara/setup?step=repository", data);

    expect(
      await screen.findByText(/An instance admin attaches this workspace's repositories/),
    ).toHaveTextContent("Its slug: mara");
    expect(screen.queryByRole("button", { name: "Attach" })).not.toBeInTheDocument();
  });

  it.each([
    ["repository", "Model provider"],
    ["provider", "Default models"],
  ])("skips the %s step to the next one", async (step, next) => {
    const user = userEvent.setup();
    renderAt(`/w/mara/setup?step=${step}`, withFreshWorkspace());

    await user.click(await screen.findByRole("button", { name: "Skip" }));

    expect(await screen.findByRole("heading", { name: next })).toBeInTheDocument();
  });

  it.each(["models", "budget"])("ends on the Board when the %s step is skipped", async (step) => {
    const user = userEvent.setup();
    renderAt(`/w/mara/setup?step=${step}`, withFreshWorkspace());

    await user.click(await screen.findByRole("button", { name: "Skip" }));

    expect(await screen.findByRole("heading", { name: "Board" })).toBeInTheDocument();
  });

  it("proposes haiku, opus, opus and sonnet for an Anthropic provider", async () => {
    renderAt("/w/mara/setup?step=models", withProvider("anthropicApiKey"));

    await screen.findByRole("combobox", { name: "Releaser" });

    expect(["Spec check", "Author", "Reviewer", "Releaser"].map((role) => selected(role))).toEqual([
      "anthropic · claude-haiku-5-5",
      "anthropic · claude-opus-5-5",
      "anthropic · claude-opus-5-5",
      "anthropic · claude-sonnet-5-5",
    ]);
  });

  it("proposes an OpenAI-compatible endpoint's model for every role", async () => {
    renderAt("/w/mara/setup?step=models", withProvider("openaiCompatible"));

    await screen.findByRole("combobox", { name: "Releaser" });

    expect(["Spec check", "Author", "Reviewer", "Releaser"].map((role) => selected(role))).toEqual(
      Array(4).fill("acme-llm · qwen3-coder-30b (no price)"),
    );
  });

  it("proposes $10 per ticket, 4 attempts, $80 a day and $5 per release", async () => {
    const user = userEvent.setup();
    renderAt("/w/mara/setup?step=models", withProvider("anthropicApiKey"));

    await user.click(await screen.findByRole("button", { name: "Save" }));

    await screen.findByRole("heading", { name: "Default budget" });
    expect(
      ["Per ticket", "Attempts", "Per day", "Per release"].map(
        (label) => (screen.getByLabelText(label) as HTMLInputElement).value,
      ),
    ).toEqual(["10", "4", "80", "5"]);
  });

  it("sets the defaults and creates no profile", async () => {
    const user = userEvent.setup();
    const data = withProvider("anthropicApiKey");
    renderAt("/w/mara/setup?step=models", data);
    await user.click(await screen.findByRole("button", { name: "Save" }));

    await user.click(await screen.findByRole("button", { name: "Save and finish" }));

    expect(await screen.findByRole("heading", { name: "Board" })).toBeInTheDocument();
    expect(data.defaults[FRESH]?.budget?.perTicket).toBe(10);
    expect(data.profiles[FRESH] ?? []).toEqual([]);
  });

  it("resumes at the first step whose thing the workspace lacks", async () => {
    const data = withFreshWorkspace();
    data.holders[repositoryId("infra")] = FRESH;

    renderAt("/w/mara/setup", data);

    expect(await screen.findByRole("heading", { name: "Model provider" })).toBeInTheDocument();
  });
});
