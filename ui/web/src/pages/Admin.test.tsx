import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";
import { sampleData } from "../fake/data";

function row(email: string) {
  const header = screen.getByRole("rowheader", { name: email });
  const tr = header.closest("tr");
  if (tr === null) throw new Error(`${email} has no row`);
  return within(tr);
}

describe("Admin", () => {
  it("leaves the super admin and the admin's own account alone", async () => {
    renderAt("/admin");

    await screen.findByRole("rowheader", { name: "root@acme.example" });

    expect(row("root@acme.example").queryByRole("button")).not.toBeInTheDocument();
    expect(row("mara@acme.example").queryByRole("button")).not.toBeInTheDocument();
    expect(row("jo@acme.example").getByRole("button", { name: "Enable" })).toBeInTheDocument();
  });

  it("lets only the super admin make an admin", async () => {
    renderAt("/admin");

    await screen.findByRole("rowheader", { name: "jo@acme.example" });

    expect(row("jo@acme.example").queryByRole("button", { name: "Make admin" })).toBeNull();
  });

  it("enables a disabled account", async () => {
    let change: unknown;
    server.use(
      http.patch("/api/v1/users/:userId", async ({ request }) => {
        change = await request.json();
        return HttpResponse.json(sampleData().users[2]);
      }),
    );
    const user = userEvent.setup();
    renderAt("/admin");

    await screen.findByRole("rowheader", { name: "jo@acme.example" });
    await user.click(row("jo@acme.example").getByRole("button", { name: "Enable" }));

    await screen.findByRole("rowheader", { name: "jo@acme.example" });
    expect(change).toEqual({ active: true });
  });

  it("shows a reset link once, for the account it resets", async () => {
    const user = userEvent.setup();
    renderAt("/admin");

    await screen.findByRole("rowheader", { name: "jo@acme.example" });
    await user.click(row("jo@acme.example").getByRole("button", { name: "Reset link" }));

    const shown = await screen.findByRole("region", { name: "Reset link" });
    expect(within(shown).getByRole("textbox", { name: "Reset link" })).toHaveValue(
      `${window.location.origin}/reset#c2FtcGxlLXNlY3JldC1mb3ItdGhlLWZha2UtYXBp`,
    );
    expect(shown).toHaveTextContent("For jo@acme.example.");
  });

  it("shows an invitation link once", async () => {
    const user = userEvent.setup();
    renderAt("/admin");

    await user.click(await screen.findByRole("button", { name: "New link" }));

    const shown = await screen.findByRole("region", { name: "Invitation link" });
    expect(within(shown).getByRole("textbox", { name: "Invitation link" })).toHaveValue(
      `${window.location.origin}/invite#c2FtcGxlLXNlY3JldC1mb3ItdGhlLWZha2UtYXBp`,
    );
  });

  it("keeps the page to admins", async () => {
    const data = sampleData();
    const jo = data.users[2];
    if (!jo) throw new Error("the sample data has a plain account");
    data.session = { ...data.session, user: jo };

    renderAt("/admin", data);

    expect(
      await screen.findByText("Only admins of this instance manage its accounts."),
    ).toBeInTheDocument();
  });
});
