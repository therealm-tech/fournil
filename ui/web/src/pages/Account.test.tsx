import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import { sampleData } from "../fake/data";

describe("Account", () => {
  it("offers to link the providers not linked yet", async () => {
    renderAt("/account");

    const sso = await screen.findByRole("button", { name: "Link SSO" });

    const form = sso.closest("form");
    expect(form).toHaveAttribute("action", "/auth/sso/login");
    expect(Object.fromEntries(new FormData(form ?? undefined))).toEqual({
      link: "true",
      returnTo: "/account",
    });
    expect(screen.queryByRole("button", { name: "Link GitHub" })).not.toBeInTheDocument();
  });

  it("unlinks an identity", async () => {
    let unlinked: string | undefined;
    server.use(
      http.delete("/api/v1/identities/:identityId", ({ params }) => {
        unlinked = String(params.identityId);
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = userEvent.setup();
    renderAt("/account");

    await user.click(await screen.findByRole("button", { name: "Unlink" }));

    await waitFor(() => expect(unlinked).toBe("0193c4e2-0000-7000-8000-0000000000b1"));
  });

  it("keeps the last sign-in method", async () => {
    const data = sampleData();
    const mara = data.session.user;
    if (!mara) throw new Error("the sample session has a user");
    data.session = { ...data.session, user: { ...mara, hasPassword: false } };

    renderAt("/account", data);

    await screen.findByRole("heading", { name: "Sign-in methods" });
    expect(screen.queryByRole("button", { name: "Unlink" })).not.toBeInTheDocument();
  });

  it("sends the current and the new password", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/password-changes", async ({ request }) => {
        sent = await request.json();
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = userEvent.setup();
    renderAt("/account");

    await user.click(await screen.findByRole("button", { name: "Change password" }));
    await user.type(screen.getByLabelText("Current password"), "the old password");
    await user.type(screen.getByLabelText("New password"), "a brand new password");
    await user.click(screen.getByRole("button", { name: "Save password" }));

    await waitFor(() =>
      expect(sent).toEqual({
        currentPassword: "the old password",
        password: "a brand new password",
      }),
    );
  });

  it("says the super admin's password comes from the configuration", async () => {
    const data = sampleData();
    const root = data.users[0];
    if (!root) throw new Error("the sample data has a super admin");
    data.session = { ...data.session, user: root };

    renderAt("/account", data);

    expect(
      await screen.findByText(
        "Managed by the instance configuration. A restart resets it from the file.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Change password" })).not.toBeInTheDocument();
  });

  it("explains why a link was refused", async () => {
    renderAt("/account?error=identity-taken");

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "This account is already linked to another Fournil account.",
    );
  });

  it("leaves a workspace", async () => {
    const user = userEvent.setup();
    renderAt("/account");
    const workspaces = await screen.findByRole("region", { name: "Workspaces" });
    const labs = (await within(workspaces).findByText("Acme Labs")).closest("li");
    if (!labs) throw new Error("Acme Labs is listed");
    await user.click(within(labs).getByRole("button", { name: "Leave" }));

    await user.click(
      within(within(labs).getByRole("group", { name: "Leave Acme Labs?" })).getByRole("button", {
        name: "Leave",
      }),
    );

    await waitFor(() =>
      expect(within(workspaces).queryByText("Acme Labs")).not.toBeInTheDocument(),
    );
  });
});
