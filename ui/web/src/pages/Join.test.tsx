import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderInBrowserAt } from "../../test/render";
import { server } from "../../test/setup";
import { sampleData } from "../fake/data";
import { problem } from "../fake/handlers";

function signedOutUntilLogIn() {
  const data = sampleData();
  let signedIn = false;
  server.use(
    http.get("/api/v1/session", () =>
      HttpResponse.json({ ...data.session, user: signedIn ? data.session.user : null }),
    ),
    http.post("/api/v1/session", () => {
      signedIn = true;
      return new HttpResponse(null, { status: 204 });
    }),
  );
}

describe("Join", () => {
  it("joins with the link's secret, and drops it from the address", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/memberships", async ({ request }) => {
        sent = await request.json();
        return problem(422, "invalid-link");
      }),
    );

    renderInBrowserAt("/join#the-secret");

    await waitFor(() => expect(sent).toEqual({ invitation: "the-secret" }));
    expect(window.location.hash).toBe("");
  });

  it("opens the workspace it joined", async () => {
    renderInBrowserAt("/join#the-secret");

    await waitFor(() => expect(window.location.pathname).toBe("/w/partners"));
  });

  it("says when the link no longer works", async () => {
    server.use(http.post("/api/v1/memberships", () => problem(422, "invalid-link")));

    renderInBrowserAt("/join#used-already");

    expect(
      await screen.findByRole("heading", { name: "This link no longer works" }),
    ).toBeInTheDocument();
  });

  it("opens the workspace of someone already a member", async () => {
    const acme = sampleData().workspaces[0];
    server.use(http.post("/api/v1/memberships", () => HttpResponse.json(acme)));

    renderInBrowserAt("/join#mine-already");

    await waitFor(() => expect(window.location.pathname).toBe("/w/acme"));
  });

  it("asks someone signed out to log in first", async () => {
    signedOutUntilLogIn();

    renderInBrowserAt("/join#the-secret");

    expect(await screen.findByRole("heading", { name: "Log in" })).toBeInTheDocument();
  });

  it("joins once the person has logged in", async () => {
    signedOutUntilLogIn();
    const user = userEvent.setup();
    renderInBrowserAt("/join#the-secret");
    await user.type(await screen.findByLabelText("Email"), "mara@acme.example");
    await user.type(screen.getByLabelText("Password"), "a long password");

    await user.click(screen.getByRole("button", { name: "Log in" }));

    await waitFor(() => expect(window.location.pathname).toBe("/w/partners"));
  });

  it("keeps nothing in the tab for a password login", async () => {
    signedOutUntilLogIn();
    renderInBrowserAt("/join#the-secret");

    await screen.findByRole("heading", { name: "Log in" });

    expect(window.sessionStorage.getItem("fournil.join")).toBeNull();
  });

  it("keeps the secret while a login provider signs the person in", async () => {
    const data = sampleData();
    server.use(
      http.get("/api/v1/session", () =>
        HttpResponse.json({
          ...data.session,
          user: null,
          providers: [{ id: "sso", kind: "oidc", name: "SSO", loginUrl: "/api/v1/login/sso" }],
        }),
      ),
    );
    const user = userEvent.setup();
    renderInBrowserAt("/join#the-secret");
    const provider = await screen.findByRole("link", { name: "Continue with SSO" });
    provider.addEventListener("click", (event) => event.preventDefault());

    await user.click(provider);

    expect(JSON.parse(window.sessionStorage.getItem("fournil.join") ?? "{}")).toMatchObject({
      secret: "the-secret",
    });
  });

  it("joins with the secret kept for a provider login, and forgets it", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/memberships", async ({ request }) => {
        sent = await request.json();
        return problem(422, "invalid-link");
      }),
    );
    window.sessionStorage.setItem(
      "fournil.join",
      JSON.stringify({ secret: "kept", until: Date.now() + 60_000 }),
    );

    renderInBrowserAt("/join");

    await waitFor(() => expect(sent).toEqual({ invitation: "kept" }));
    expect(window.sessionStorage.getItem("fournil.join")).toBeNull();
  });

  it("ignores a secret kept longer than a login lasts", async () => {
    window.sessionStorage.setItem(
      "fournil.join",
      JSON.stringify({ secret: "stale", until: Date.now() - 1 }),
    );

    renderInBrowserAt("/join");

    expect(await screen.findByText(/Ask an owner or an admin/)).toBeInTheDocument();
  });
});
