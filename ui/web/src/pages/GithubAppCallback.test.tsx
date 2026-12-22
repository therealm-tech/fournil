import { screen, waitFor } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt, renderInBrowserAt } from "../../test/render";
import { server } from "../../test/setup";

const STATE = "a".repeat(64);

function pending(state = STATE) {
  sessionStorage.setItem(
    "fournil.githubAppManifest",
    JSON.stringify({ state, name: "fournil-acme", slug: "acme" }),
  );
}

describe("GithubAppCallback", () => {
  it("turns GitHub's code into a connection, then offers to install the app", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/workspaces/:slug/forge-connections", async ({ request }) => {
        sent = await request.clone().json();
        return undefined;
      }),
    );
    pending();

    renderAt(`/w/acme/connections/github-app?code=c0de&state=${STATE}`);

    expect(await screen.findByRole("link", { name: "Install on GitHub" })).toHaveAttribute(
      "href",
      "https://github.com/apps/fournil-acme/installations/new",
    );
    expect(sent).toEqual({ name: "fournil-acme", kind: "githubApp", manifestCode: "c0de" });
  });

  it("sends nothing for a state this browser did not start", async () => {
    let posted = false;
    server.use(
      http.post("/api/v1/workspaces/:slug/forge-connections", () => {
        posted = true;
        return HttpResponse.json({}, { status: 500 });
      }),
    );
    pending("b".repeat(64));

    renderAt(`/w/acme/connections/github-app?code=c0de&state=${STATE}`);

    expect(await screen.findByRole("alert")).toHaveTextContent("Create it again.");
    await waitFor(() => expect(posted).toBe(false));
  });

  it("sends nothing for a manifest another workspace sent", async () => {
    let posted = false;
    server.use(
      http.post("/api/v1/workspaces/:slug/forge-connections", () => {
        posted = true;
        return HttpResponse.json({}, { status: 500 });
      }),
    );
    sessionStorage.setItem(
      "fournil.githubAppManifest",
      JSON.stringify({ state: STATE, name: "fournil-globex", slug: "globex" }),
    );

    renderAt(`/w/acme/connections/github-app?code=c0de&state=${STATE}`);

    expect(await screen.findByRole("alert")).toHaveTextContent("Create it again.");
    await waitFor(() => expect(posted).toBe(false));
  });

  it("takes the code out of the address bar", async () => {
    pending();

    renderInBrowserAt(`/w/acme/connections/github-app?code=c0de&state=${STATE}`);

    await screen.findByRole("link", { name: "Install on GitHub" });
    expect(window.location.search).toBe("");
  });

  it("says GitHub no longer holds a code already used", async () => {
    pending();

    renderAt(`/w/acme/connections/github-app?code=used&state=${STATE}`);

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "GitHub: GitHub no longer holds this manifest code",
    );
  });
});
