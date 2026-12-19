import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt, renderInBrowserAt } from "../../test/render";
import { server } from "../../test/setup";
import { sampleDataAs } from "../fake/data";

const MEMBERS = "/w/acme/members";
const SAM = "0193c4e2-0000-7000-8000-000000000005";

async function row(email: string) {
  const header = await screen.findByRole("rowheader", { name: new RegExp(`^${email}`) });
  const found = header.closest("tr");
  if (found === null) throw new Error(`no row for ${email}`);
  return within(found);
}

describe("Members", () => {
  it("lists the members with their role and how they sign in", async () => {
    renderAt(MEMBERS);

    const sam = await row("sam@acme.example");

    expect(sam.getByRole("combobox", { name: "Role of sam@acme.example" })).toHaveValue("member");
    expect(sam.getByRole("cell", { name: "SSO" })).toBeInTheDocument();
  });

  it("changes a member's role", async () => {
    let sent: unknown;
    server.use(
      http.put("/api/v1/workspaces/:slug/members/:userId", async ({ params, request }) => {
        sent = { userId: params.userId, ...((await request.json()) as object) };
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = userEvent.setup();
    renderAt(MEMBERS);
    const sam = await row("sam@acme.example");

    await user.selectOptions(sam.getByRole("combobox"), "viewer");

    await waitFor(() => expect(sent).toEqual({ userId: SAM, role: "viewer" }));
  });

  it("offers an admin only the roles of members and viewers", async () => {
    renderAt(MEMBERS, sampleDataAs("admin"));

    const sam = await row("sam@acme.example");

    expect(
      within(sam.getByRole("combobox"))
        .getAllByRole("option")
        .map((option) => option.textContent),
    ).toEqual(["member", "viewer"]);
  });

  it("keeps an admin from changing or removing another admin", async () => {
    renderAt(MEMBERS, sampleDataAs("admin"));

    const lin = await row("lin@acme.example");

    expect(lin.queryByRole("combobox")).not.toBeInTheDocument();
    expect(lin.queryByRole("button", { name: "Remove" })).not.toBeInTheDocument();
  });

  it("removes a member once confirmed", async () => {
    let removed: unknown;
    server.use(
      http.delete("/api/v1/workspaces/:slug/members/:userId", ({ params }) => {
        removed = params.userId;
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = userEvent.setup();
    renderAt(MEMBERS);
    const sam = await row("sam@acme.example");
    await user.click(sam.getByRole("button", { name: "Remove" }));

    await user.click(
      within(sam.getByRole("group", { name: "Remove sam@acme.example?" })).getByRole("button", {
        name: "Remove",
      }),
    );

    await waitFor(() => expect(removed).toBe(SAM));
  });

  it("says the last owner cannot leave", async () => {
    const user = userEvent.setup();
    renderAt(MEMBERS);
    const me = await row("mara@acme.example");
    await user.click(me.getByRole("button", { name: "Leave" }));

    await user.click(
      within(me.getByRole("group", { name: "Leave Acme?" })).getByRole("button", {
        name: "Leave",
      }),
    );

    expect(await me.findByRole("alert")).toHaveTextContent(
      "A workspace keeps at least one owner. Make someone else owner first.",
    );
  });

  it("leaves the workspace and goes to another one", async () => {
    const user = userEvent.setup();
    renderInBrowserAt(MEMBERS, sampleDataAs("admin"));
    const me = await row("mara@acme.example");
    await user.click(me.getByRole("button", { name: "Leave" }));

    await user.click(
      within(me.getByRole("group", { name: "Leave Acme?" })).getByRole("button", {
        name: "Leave",
      }),
    );

    await waitFor(() => expect(window.location.pathname).toBe("/w/labs"));
  });

  it("shows a new invitation's link once, to copy", async () => {
    const user = userEvent.setup();
    renderAt(MEMBERS);
    await user.type(await screen.findByLabelText("Email"), "new@acme.example");
    await user.selectOptions(screen.getByLabelText("Role"), "viewer");

    await user.click(screen.getByRole("button", { name: "Create invitation link" }));

    const shown = await screen.findByRole("region", { name: "Invitation link" });
    expect(within(shown).getByRole("textbox")).toHaveValue(
      `${window.location.origin}/join#c2FtcGxlLXNlY3JldC1mb3ItdGhlLWZha2UtYXBp`,
    );
    expect(within(shown).getByRole("button", { name: "Copy" })).toBeInTheDocument();
  });

  it("says who used an invitation", async () => {
    renderAt(MEMBERS);

    const used = await row("ops@acme.example");

    expect(used.getByRole("cell", { name: "Used by jo@acme.example" })).toBeInTheDocument();
    expect(used.queryByRole("button", { name: "Delete" })).not.toBeInTheDocument();
  });

  it("deletes a pending invitation", async () => {
    let deleted: unknown;
    server.use(
      http.delete("/api/v1/workspaces/:slug/invitations/:invitationId", ({ params }) => {
        deleted = params.invitationId;
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = userEvent.setup();
    renderAt(MEMBERS);
    const pending = await row("dev@acme.example");

    await user.click(pending.getByRole("button", { name: "Delete" }));

    await waitFor(() => expect(deleted).toBe("0193c4e2-0000-7000-8000-0000000000d1"));
  });

  it("is closed to members", async () => {
    renderAt(MEMBERS, sampleDataAs("member"));

    expect(
      await screen.findByText("Only owners and admins of this workspace open this page."),
    ).toBeInTheDocument();
  });
});
