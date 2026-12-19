import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderInBrowserAt } from "../../test/render";
import { server } from "../../test/setup";

describe("Invite", () => {
  it("creates the account with the link's secret, and drops it from the address", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/users", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json(
          { type: "invalid", title: "invalid", status: 422 },
          { status: 422 },
        );
      }),
    );
    const user = userEvent.setup();
    renderInBrowserAt("/invite#the-secret");

    await user.type(await screen.findByLabelText("Email"), "new@acme.example");
    await user.type(screen.getByLabelText("Password"), "twelve chars ok");
    await user.click(screen.getByRole("button", { name: "Create account" }));

    await waitFor(() =>
      expect(sent).toEqual({
        invitation: "the-secret",
        email: "new@acme.example",
        password: "twelve chars ok",
      }),
    );
    expect(window.location.hash).toBe("");
  });

  it("says when the link no longer works", async () => {
    server.use(
      http.post("/api/v1/users", () =>
        HttpResponse.json({ type: "invalid-link", title: "invalid", status: 422 }, { status: 422 }),
      ),
    );
    const user = userEvent.setup();
    renderInBrowserAt("/invite#used-already");

    await user.type(await screen.findByLabelText("Email"), "new@acme.example");
    await user.type(screen.getByLabelText("Password"), "twelve chars ok");
    await user.click(screen.getByRole("button", { name: "Create account" }));

    expect(
      await screen.findByRole("heading", { name: "This link no longer works" }),
    ).toBeInTheDocument();
  });

  it("says an address with no secret leads nowhere", async () => {
    renderInBrowserAt("/invite");

    expect(
      await screen.findByRole("heading", { name: "This link no longer works" }),
    ).toBeInTheDocument();
  });
});
