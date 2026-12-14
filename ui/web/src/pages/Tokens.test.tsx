import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import type { TokenResponse } from "../api/types";
import { sampleData } from "../fake/data";

describe("Tokens", () => {
  it("shows the token it created", async () => {
    const user = userEvent.setup();
    renderAt("/tokens");

    await user.click(await screen.findByRole("button", { name: "Create token" }));

    const created = await screen.findByRole("region", { name: "New token" });
    expect(within(created).getByRole("textbox", { name: "Token" })).toHaveValue(
      "fournil_eyJ2IjoxfQ.c2lnbmF0dXJl",
    );
    expect(within(created).getByText("0193c4e2-7b5a-7c3e-9f1d-2a4b6c8d0e1f")).toBeInTheDocument();
  });

  it("lists the identities the created token holds, as the API answered them", async () => {
    server.use(
      http.post("/api/v1/tokens", () =>
        HttpResponse.json<TokenResponse>(
          {
            token: "fournil_eyJ2IjoxfQ.c2lnbmF0dXJl",
            id: "0193c4e2-7b5a-7c3e-9f1d-2a4b6c8d0e1f",
            expiresAt: "2027-01-13T10:00:00Z",
            identities: [{ forgeId: "gitlab", accountId: "7", login: "grace" }],
          },
          { status: 201 },
        ),
      ),
    );
    const user = userEvent.setup();
    renderAt("/tokens");

    await user.click(await screen.findByRole("button", { name: "Create token" }));

    const covered = within(await screen.findByRole("region", { name: "New token" })).getByRole(
      "list",
      { name: "Covered" },
    );
    expect(covered).toHaveTextContent("@grace on GitLab (gitlab.example.com)");
    expect(covered).not.toHaveTextContent("@mara");
  });

  it("lists the identities a token covers", async () => {
    renderAt("/tokens");

    const covers = await screen.findByRole("region", { name: "Covers" });

    expect(covers).toHaveTextContent("@mara on GitHub (github.com)");
  });

  it("asks to log in to the other forges first", async () => {
    renderAt("/tokens");

    const link = await screen.findByRole("link", {
      name: "Log in with GitLab (gitlab.example.com)",
    });

    expect(link).toHaveAttribute("href", "/auth/gitlab/login?returnTo=%2Ftokens");
  });

  it("says why it creates no token without a session key file", async () => {
    const data = sampleData();
    data.session.canCreateTokens = false;

    renderAt("/tokens", data);

    expect(await screen.findByText(/creates no API tokens/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Create token" })).not.toBeInTheDocument();
  });

  it("links the tokens page from the identity", async () => {
    renderAt("/");

    const link = await screen.findByRole("link", { name: "API tokens" });

    expect(link).toHaveAttribute("href", "/tokens");
  });

  it("hides the tokens link when tokens cannot be created", async () => {
    const data = sampleData();
    data.session.canCreateTokens = false;
    renderAt("/", data);

    await screen.findByText("@mara");

    expect(screen.queryByRole("link", { name: "API tokens" })).not.toBeInTheDocument();
  });
});
