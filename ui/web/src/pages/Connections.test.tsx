import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it, vi } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import { sampleDataAs } from "../fake/data";

const CONNECTIONS = "/w/acme/connections";

async function row(name: string) {
  const header = await screen.findByRole("rowheader", { name: new RegExp(`^${name}`) });
  const found = header.closest("tr");
  if (found === null) throw new Error(`no row for ${name}`);
  return within(found);
}

describe("Connections", () => {
  it("shows whose token each connection holds and when it expires", async () => {
    renderAt(CONNECTIONS);

    const gitlab = await row("corp-gitlab");

    expect(gitlab.getByText("project_7_bot")).toBeInTheDocument();
    expect(gitlab.getByText(/^Expires /)).toHaveClass("alert");
  });

  it("says why a connection no longer serves", async () => {
    const data = sampleDataAs("admin");
    for (const connection of Object.values(data.forgeConnections).flat()) {
      connection.unusableReason = "GitHub refused this token";
    }
    renderAt(CONNECTIONS, data);

    const github = await row("github");

    expect(github.getByText("Unusable: GitHub refused this token")).toBeInTheDocument();
  });

  it("sends a GitHub organization the manifest of an app with the adapter's permissions", async () => {
    let sent: HTMLFormElement | undefined;
    vi.spyOn(HTMLFormElement.prototype, "submit").mockImplementation(function (
      this: HTMLFormElement,
    ) {
      sent = this;
    });
    const user = userEvent.setup();
    renderAt(CONNECTIONS);
    await user.click(await screen.findByRole("button", { name: "Add a connection" }));
    await user.type(screen.getByLabelText("Organization"), "acme-org");

    await user.click(screen.getByRole("button", { name: "Create on GitHub" }));

    expect(sent?.action).toMatch(
      /^https:\/\/github\.com\/organizations\/acme-org\/settings\/apps\/new\?state=[0-9a-f]{64}$/,
    );
    const manifest = JSON.parse(new FormData(sent).get("manifest") as string);
    expect(manifest).toMatchObject({
      name: "fournil-acme",
      redirect_url: `${window.location.origin}/w/acme/connections/github-app`,
      public: false,
      default_permissions: { contents: "write", pull_requests: "write", checks: "read" },
    });
  });

  it("offers to install a GitHub App", async () => {
    const data = sampleDataAs("admin");
    const [first] = Object.values(data.forgeConnections).flat();
    if (first) {
      first.kind = "githubApp";
      first.installUrl = "https://github.com/apps/github/installations/new";
    }
    renderAt(CONNECTIONS, data);

    const app = await row("github");

    expect(app.getByRole("link", { name: "Install on GitHub" })).toHaveAttribute(
      "href",
      "https://github.com/apps/github/installations/new",
    );
  });

  it("asks for a token in a password field, never filled in", async () => {
    const user = userEvent.setup();
    renderAt(CONNECTIONS);
    await user.click(await screen.findByRole("button", { name: "Add a connection" }));

    await user.click(screen.getByRole("radio", { name: "GitHub fine-grained token" }));

    const token = screen.getByLabelText("Token");
    expect(token).toHaveAttribute("type", "password");
    expect(token).toHaveValue("");
  });

  it("sends a GitLab connection with its instance", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/workspaces/:slug/forge-connections", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json({}, { status: 500 });
      }),
    );
    const user = userEvent.setup();
    renderAt(CONNECTIONS);
    await user.click(await screen.findByRole("button", { name: "Add a connection" }));
    await user.click(screen.getByRole("radio", { name: "GitLab token" }));
    await user.type(screen.getByLabelText("Name"), "gitlab");
    await user.type(screen.getByLabelText("GitLab URL"), "https://gitlab.acme.example");
    await user.type(screen.getByLabelText("Token"), "glpat-x");

    await user.click(screen.getByRole("button", { name: "Add connection" }));

    await waitFor(() =>
      expect(sent).toEqual({
        name: "gitlab",
        kind: "gitlabToken",
        url: "https://gitlab.acme.example",
        credential: "glpat-x",
      }),
    );
  });

  it("asks no URL for a GitHub token", async () => {
    const user = userEvent.setup();
    renderAt(CONNECTIONS);
    await user.click(await screen.findByRole("button", { name: "Add a connection" }));

    await user.click(screen.getByRole("radio", { name: "GitHub fine-grained token" }));

    expect(screen.queryByLabelText("GitLab URL")).not.toBeInTheDocument();
  });

  it("points at the token the forge refused", async () => {
    const user = userEvent.setup();
    renderAt(CONNECTIONS);
    await user.click(await screen.findByRole("button", { name: "Add a connection" }));
    await user.click(screen.getByRole("radio", { name: "GitHub fine-grained token" }));
    await user.type(screen.getByLabelText("Name"), "second");
    await user.type(screen.getByLabelText("Token"), "refused");

    await user.click(screen.getByRole("button", { name: "Add connection" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Credential: GitLab refused this token",
    );
  });

  it("says when the forge does not answer", async () => {
    server.use(
      http.post("/api/v1/workspaces/:slug/forge-connections", () =>
        HttpResponse.json(
          { type: "forge-unavailable", title: "down", status: 502 },
          { status: 502, headers: { "Content-Type": "application/problem+json" } },
        ),
      ),
    );
    const user = userEvent.setup();
    renderAt(CONNECTIONS);
    await user.click(await screen.findByRole("button", { name: "Add a connection" }));
    await user.click(screen.getByRole("radio", { name: "GitHub fine-grained token" }));
    await user.type(screen.getByLabelText("Name"), "second");
    await user.type(screen.getByLabelText("Token"), "github_pat_x");

    await user.click(screen.getByRole("button", { name: "Add connection" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("The forge did not answer.");
  });

  it("renames a connection without sending a token", async () => {
    let sent: unknown;
    server.use(
      http.patch(
        "/api/v1/workspaces/:slug/forge-connections/:connectionId",
        async ({ request }) => {
          sent = await request.json();
          return HttpResponse.json({}, { status: 500 });
        },
      ),
    );
    const user = userEvent.setup();
    renderAt(CONNECTIONS);
    await user.click((await row("github")).getByRole("button", { name: "Edit" }));
    const form = within(screen.getByRole("region", { name: "Edit connection" }));
    await user.clear(form.getByLabelText("Name"));
    await user.type(form.getByLabelText("Name"), "github-bot");

    await user.click(form.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(sent).toEqual({ name: "github-bot" }));
  });

  it("clears the expiry warning once the token is replaced", async () => {
    const user = userEvent.setup();
    renderAt(CONNECTIONS);
    await user.click((await row("corp-gitlab")).getByRole("button", { name: "Edit" }));
    const form = within(screen.getByRole("region", { name: "Edit connection" }));
    await user.type(form.getByLabelText("New token"), "glpat-renewed");

    await user.click(form.getByRole("button", { name: "Save" }));

    expect(await (await row("corp-gitlab")).findByText("No expiry")).toBeInTheDocument();
  });

  it("says how many repositories deleting a connection switches and detaches", async () => {
    const user = userEvent.setup();
    const data = sampleDataAs("admin");
    for (const connection of Object.values(data.forgeConnections).flat()) {
      connection.switchableRepositories = 1;
    }
    renderAt(CONNECTIONS, data);
    const github = await row("github");

    await user.click(github.getByRole("button", { name: "Delete" }));

    expect(
      await github.findByText(
        /^1\srepository switches to another connection\. Detaches \d+\srepositor(y|ies) and cancels their runs\.$/,
      ),
    ).toBeInTheDocument();
  });

  it("deletes a connection", async () => {
    const user = userEvent.setup();
    renderAt(CONNECTIONS);
    const github = await row("github");
    await user.click(github.getByRole("button", { name: "Delete" }));

    await user.click(github.getByRole("button", { name: "Delete" }));

    await waitFor(() =>
      expect(screen.queryByRole("rowheader", { name: /^github/ })).not.toBeInTheDocument(),
    );
  });
});
