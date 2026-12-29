import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { server } from "../../test/setup";

async function quotas() {
  return within(await screen.findByRole("region", { name: "Quotas" }));
}

/** The row of an account, once the quotas are read. */
async function row(email: string) {
  const header = await (await quotas()).findByRole("rowheader", { name: email });
  const tr = header.closest("tr");
  if (tr === null) throw new Error(`${email} has no row`);
  return tr;
}

async function editing(email: string) {
  const user = userEvent.setup();
  renderAt("/admin");
  await user.click(within(await row(email)).getByRole("button", { name: "Edit" }));
  return { user, form: within(screen.getByRole("form", { name: `Quotas of ${email}` })) };
}

describe("Quotas", () => {
  it("tells an exception from the quotas of the instance", async () => {
    renderAt("/admin");

    const jo = await row("jo@acme.example");

    expect(jo).toHaveTextContent("2 Exception240 min");
    expect(await row("mara@acme.example")).toHaveTextContent("10240 min");
  });

  it("sets an exception for one quota and leaves the other to the instance", async () => {
    const { user, form } = await editing("mara@acme.example");

    await user.type(form.getByLabelText("Longest run (minutes)"), "90");
    await user.click(form.getByRole("button", { name: "Save" }));

    await waitFor(async () =>
      expect(await row("mara@acme.example")).toHaveTextContent("1090 min Exception"),
    );
  });

  it("deletes the exception whose fields are emptied", async () => {
    const { user, form } = await editing("jo@acme.example");

    await user.clear(form.getByLabelText("Runs at once"));
    await user.click(form.getByRole("button", { name: "Save" }));

    await waitFor(async () => expect(await row("jo@acme.example")).toHaveTextContent("10240 min"));
  });

  it("keeps the form open on an exception the instance refuses", async () => {
    server.use(
      http.put("/api/v1/quota-exceptions/:userId", () =>
        HttpResponse.json(
          { type: "forbidden", title: "Forbidden", status: 403 },
          { status: 403, headers: { "content-type": "application/problem+json" } },
        ),
      ),
    );
    const { user, form } = await editing("jo@acme.example");

    await user.click(form.getByRole("button", { name: "Save" }));

    expect(await form.findByRole("alert")).toBeInTheDocument();
  });
});
