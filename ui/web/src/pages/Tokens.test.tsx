import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import { ACME, LABS } from "../fake/data";

describe("Tokens", () => {
  it("lists the tokens of the account", async () => {
    renderAt("/tokens");

    expect(await screen.findByRole("rowheader", { name: "ci" })).toBeInTheDocument();
  });

  it("shows the token it created, once", async () => {
    const user = userEvent.setup();
    renderAt("/tokens");

    await user.type(await screen.findByLabelText("Name"), "deploy");
    await user.click(screen.getByRole("button", { name: "Create token" }));

    const shown = await screen.findByRole("region", { name: "Token" });
    expect(within(shown).getByRole("textbox", { name: "Token" })).toHaveValue(
      "fournil_c2FtcGxlLXRva2VuLWZvci10aGUtZmFrZS1hcGktb25seQ",
    );
    expect(shown).toHaveTextContent("Shown once");
  });

  it("asks for the lifetime it was given", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/tokens", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json(
          { type: "invalid", title: "invalid", status: 422 },
          { status: 422 },
        );
      }),
    );
    const user = userEvent.setup();
    renderAt("/tokens");

    await user.type(await screen.findByLabelText("Name"), "deploy");
    const days = screen.getByLabelText("Expires after (days)");
    await user.clear(days);
    await user.type(days, "7");
    await user.click(screen.getByRole("button", { name: "Create token" }));

    await screen.findByRole("alert");
    expect(sent).toEqual({
      name: "deploy",
      expiresInDays: 7,
      workspaceId: ACME,
      createsTickets: false,
    });
  });

  it("revokes a token", async () => {
    let revoked: string | undefined;
    server.use(
      http.delete("/api/v1/tokens/:tokenId", ({ params }) => {
        revoked = String(params.tokenId);
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = userEvent.setup();
    renderAt("/tokens");

    await user.click(await screen.findByRole("button", { name: "Revoke" }));

    await screen.findByRole("rowheader", { name: "ci" });
    expect(revoked).toBe("0193c4e2-7b5a-7c3e-9f1d-2a4b6c8d0e1f");
  });

  it("makes a token for the workspace chosen", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/tokens", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json(
          { type: "invalid", title: "invalid", status: 422 },
          { status: 422 },
        );
      }),
    );
    const user = userEvent.setup();
    renderAt("/tokens");
    await user.type(await screen.findByLabelText("Name"), "deploy");
    await user.selectOptions(screen.getByLabelText("Workspace"), "Acme Labs");

    await user.click(screen.getByRole("button", { name: "Create token" }));

    await screen.findByRole("alert");
    expect(sent).toMatchObject({ workspaceId: LABS });
  });

  it("makes a token that creates tickets once ticked", async () => {
    const user = userEvent.setup();
    let sent: unknown;
    server.use(
      http.post("/api/v1/tokens", async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json(
          { type: "invalid", title: "invalid", status: 422 },
          { status: 422 },
        );
      }),
    );
    renderAt("/tokens");
    await user.type(await screen.findByLabelText("Name"), "agent");
    await user.click(screen.getByRole("checkbox", { name: "May create tickets" }));

    await user.click(screen.getByRole("button", { name: "Create token" }));

    await screen.findByRole("alert");
    expect(sent).toMatchObject({ createsTickets: true });
  });

  it("shows the workspace of each token", async () => {
    renderAt("/tokens");

    const row = (await screen.findByRole("rowheader", { name: "ci" })).closest("tr");

    expect(row).toHaveTextContent("Acme");
  });
});
