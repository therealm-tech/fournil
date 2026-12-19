import { screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";

function signedOut() {
  server.use(
    http.get("/api/v1/workspaces/:slug", () =>
      HttpResponse.json({ type: "unauthenticated", title: "log in", status: 401 }, { status: 401 }),
    ),
  );
}

async function logIn(password: string) {
  const user = userEvent.setup();
  await user.type(await screen.findByLabelText("Email"), "mara@acme.example");
  await user.type(screen.getByLabelText("Password"), password);
  await user.click(screen.getByRole("button", { name: "Log in" }));
}

describe("Login", () => {
  it("offers the login providers, coming back to the page asked for", async () => {
    signedOut();

    renderAt("/w/acme/runs");

    const github = await screen.findByRole("button", { name: "Continue with GitHub" });
    const form = github.closest("form");
    expect(form).toHaveAttribute("method", "post");
    expect(form).toHaveAttribute("action", "/auth/github/login");
    expect(Object.fromEntries(new FormData(form ?? undefined))).toEqual({
      returnTo: "/w/acme/runs",
    });
  });

  it("sends the email and password it was given", async () => {
    signedOut();
    let sent: unknown;
    server.use(
      http.post("/api/v1/session", async ({ request }) => {
        sent = await request.json();
        return new HttpResponse(null, { status: 204 });
      }),
    );
    renderAt("/w/acme/runs");

    await logIn("correct horse battery");

    await screen.findByRole("heading", { name: "Log in" });
    expect(sent).toEqual({ email: "mara@acme.example", password: "correct horse battery" });
  });

  it("says the login is wrong without saying which part", async () => {
    signedOut();
    server.use(
      http.post("/api/v1/session", () =>
        HttpResponse.json(
          { type: "wrong-credentials", title: "wrong", status: 401 },
          { status: 401 },
        ),
      ),
    );
    renderAt("/w/acme/runs");

    await logIn("not the password");

    expect(await screen.findByText("Wrong email or password.")).toBeInTheDocument();
  });

  it("says how long to wait after too many attempts", async () => {
    signedOut();
    server.use(
      http.post("/api/v1/session", () =>
        HttpResponse.json(
          { type: "too-many-attempts", title: "wait", status: 429 },
          { status: 429, headers: { "Retry-After": "540" } },
        ),
      ),
    );
    renderAt("/w/acme/runs");

    await logIn("not the password");

    expect(
      await screen.findByText("Too many attempts. Try again in 9 minutes."),
    ).toBeInTheDocument();
  });

  it("explains why a provider login was refused", async () => {
    renderAt("/login?error=not-allowed");

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "This email isn't allowed on this instance.",
    );
  });
});
