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

async function clickJoin() {
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name: "Join" }));
}

describe("Join", () => {
  it("shows the workspace and the role, and joins nothing on its own", async () => {
    let joined = false;
    server.use(
      http.post("/api/v1/memberships", () => {
        joined = true;
        return problem(422, "invalid-link");
      }),
    );

    renderInBrowserAt("/join#the-secret");

    expect(await screen.findByRole("heading", { name: "Join Partners" })).toBeInTheDocument();
    expect(screen.getByText("Role: member")).toBeInTheDocument();
    expect(joined).toBe(false);
  });

  it("reads the preview with the link's secret in the body, and drops it from the address", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/membership-previews", async ({ request }) => {
        sent = await request.json();
        return problem(422, "invalid-link");
      }),
    );

    renderInBrowserAt("/join#the-secret");

    await waitFor(() => expect(sent).toEqual({ invitation: "the-secret" }));
    expect(window.location.hash).toBe("");
  });

  it("joins with the link's secret on a click", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/memberships", async ({ request }) => {
        sent = await request.json();
        return problem(422, "invalid-link");
      }),
    );
    renderInBrowserAt("/join#the-secret");

    await clickJoin();

    await waitFor(() => expect(sent).toEqual({ invitation: "the-secret" }));
  });

  it("opens the workspace it joined", async () => {
    renderInBrowserAt("/join#the-secret");

    await clickJoin();

    await waitFor(() => expect(window.location.pathname).toBe("/w/partners"));
  });

  it("says when the link no longer works", async () => {
    server.use(http.post("/api/v1/membership-previews", () => problem(422, "invalid-link")));

    renderInBrowserAt("/join#used-already");

    expect(
      await screen.findByRole("heading", { name: "This link no longer works" }),
    ).toBeInTheDocument();
  });

  it("says when the link stopped working before the click", async () => {
    server.use(http.post("/api/v1/memberships", () => problem(422, "invalid-link")));
    renderInBrowserAt("/join#used-meanwhile");

    await clickJoin();

    expect(
      await screen.findByRole("heading", { name: "This link no longer works" }),
    ).toBeInTheDocument();
  });

  it("opens the workspace of someone already a member", async () => {
    const acme = sampleData().workspaces[0];
    server.use(http.post("/api/v1/memberships", () => HttpResponse.json(acme)));
    renderInBrowserAt("/join#mine-already");

    await clickJoin();

    await waitFor(() => expect(window.location.pathname).toBe("/w/acme"));
  });

  it("asks someone signed out to log in, showing the workspace and the role", async () => {
    signedOutUntilLogIn();

    renderInBrowserAt("/join#the-secret");

    expect(await screen.findByRole("heading", { name: "Join Partners" })).toBeInTheDocument();
    expect(screen.getByText("Role: member")).toBeInTheDocument();
    expect(screen.getByLabelText("Password")).toBeInTheDocument();
  });

  it("offers to join once the person has logged in", async () => {
    signedOutUntilLogIn();
    const user = userEvent.setup();
    renderInBrowserAt("/join#the-secret");
    await user.type(await screen.findByLabelText("Email"), "mara@acme.example");
    await user.type(screen.getByLabelText("Password"), "a long password");

    await user.click(screen.getByRole("button", { name: "Log in" }));

    expect(await screen.findByRole("button", { name: "Join" })).toBeInTheDocument();
  });

  it("sends the link's secret with a provider login, never keeping it in the browser", async () => {
    const data = sampleData();
    server.use(
      http.get("/api/v1/session", () =>
        HttpResponse.json({
          ...data.session,
          user: null,
          providers: [{ id: "sso", kind: "oidc", name: "SSO", loginUrl: "/auth/sso/login" }],
        }),
      ),
    );

    renderInBrowserAt("/join#the-secret");

    const provider = await screen.findByRole("button", { name: "Continue with SSO" });
    expect(screen.getByRole("heading", { name: "Join Partners" })).toBeInTheDocument();
    expect(Object.fromEntries(new FormData(provider.closest("form") ?? undefined))).toEqual({
      returnTo: "/join",
      invitation: "the-secret",
    });
    expect(window.sessionStorage.length).toBe(0);
    expect(window.localStorage.length).toBe(0);
  });

  it("says when a provider login found the link no longer works", async () => {
    renderInBrowserAt("/join?error=invalid-link");

    expect(await screen.findByText(/Ask an owner or an admin/)).toBeInTheDocument();
  });
});
